//! Regression contracts compiled during construction and executed in the
//! final fast lane, after the main-bound adversarial review.

use super::background_jobs::*;
use super::sqlite::SqliteStore;

fn enqueue(now_ms: i64) -> EnqueueJob {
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
        dedupe_key: "fragment:1".to_owned(),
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

/// Give `request` content of its own. Builds of the same bytes wait for one
/// read; a test of the reader limits wants unrelated ones.
fn reads_other_bytes(request: &mut EnqueueJob, source: &str) {
    let JobPayload::FragmentIndexBuild { source_sha256, .. } = &mut request.payload else {
        unreachable!("enqueue builds an index");
    };
    *source_sha256 = source.repeat(64);
}

fn claim(job_id: &str, revision: i64, now_ms: i64) -> ClaimJob {
    ClaimJob {
        job_id: job_id.to_owned(),
        expected_revision: revision,
        node_id: "node-a".to_owned(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::FragmentIndexBuild,
        payload_version: 1,
        now_ms,
        dispatched_at_ms: now_ms,
    }
}

async fn claimed(store: &SqliteStore, request: ClaimJob) -> BackgroundJob {
    match store.claim_job(request).await.expect("claim") {
        ClaimOutcome::Claimed { job } => *job,
        outcome => panic!("expected claim, got {outcome:?}"),
    }
}

#[tokio::test]
async fn split_truehd_publication_commits_only_the_matching_live_attempt() {
    check_soundtrack_publication(SoundtrackProof::TrueHd).await;
}
#[tokio::test]
async fn audio_packet_publication_commits_only_the_matching_live_attempt() {
    check_soundtrack_publication(SoundtrackProof::Packets).await;
}
async fn check_soundtrack_publication(proof: SoundtrackProof) {
    let dir = tempfile::tempdir().expect("owned database directory");
    let path = dir.path().join("jobs.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(path).expect("fixture connection");
    db.execute_batch(
        "INSERT INTO libraries (id,name,kind,paths) VALUES (1,'films','movies','[]');
         INSERT INTO items (id,library_id,kind,title,sort_title) VALUES (1,1,'movie','film','film');
         INSERT INTO files (id,item_id,path,size,mtime) VALUES (1,1,'/film.mkv',100,1);",
    )
    .expect("catalogue fixture");

    let key = "a".repeat(64);
    let witness = "b".repeat(64);
    let mut request = enqueue(1000);
    request.payload = JobPayload::SplitTrueHdPrepare {
        file_id: 1,
        source_size: 100,
        source_mtime: 1,
        source_object_version: "object-v1".into(),
        demand_key: key.clone(),
        target_node_id: "node-a".into(),
    };
    if proof == SoundtrackProof::Packets {
        request.payload = JobPayload::AudioPacketPrepare {
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
            source_object_version: "object-v1".into(),
            demand_key: key.clone(),
            target_node_id: "node-a".into(),
            contract: "sample".into(),
        };
    }
    request.request.target_node_id = Some("node-a".into());
    request.dedupe_key = proof.key(&key, "node-a");
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("enqueue");
    let mut admission = claim(&id, 0, 1001);
    admission.kind = if proof == SoundtrackProof::Packets {
        JobKind::AudioPacketPrepare
    } else {
        JobKind::SplitTrueHdPrepare
    };
    let token = claimed(&store, admission).await.token.expect("owned job");

    let other = if proof == SoundtrackProof::Packets {
        SoundtrackProof::TrueHd
    } else {
        SoundtrackProof::Packets
    };
    assert!(!store
        .publish_soundtrack(other, &token, "object-v1", &key, &witness, 1002)
        .await
        .expect("wrong proof rejected"));
    assert!(!store
        .publish_soundtrack(proof, &token, "object-v2", &key, &witness, 1002)
        .await
        .expect("unrelated source must be refused"));
    let mut stale = token.clone();
    stale.revision += 1;
    assert!(!store
        .publish_soundtrack(proof, &stale, "object-v1", &key, &witness, 1002)
        .await
        .expect("unrelated revision must be refused"));
    assert!(store
        .publish_soundtrack(proof, &token, "object-v1", &key, &witness, 1002)
        .await
        .expect("exact publication"));
    assert!(store
        .publish_soundtrack(proof, &token, "object-v1", &key, &witness, 1003)
        .await
        .expect("lost acknowledgement can be resolved"));
    assert!(!store
        .publish_soundtrack(proof, &token, "object-v1", &key, &"c".repeat(64), 1003)
        .await
        .expect("succeeded attempt cannot change its witness"));
    let job = store
        .background_job(&id)
        .await
        .expect("job read")
        .expect("job");
    assert_eq!(
        store
            .latest_soundtrack_job(proof, &key, "node-a")
            .await
            .expect("placement lookup")
            .expect("node soundtrack")
            .id,
        id,
    );
    assert!(store
        .latest_soundtrack_job(proof, &key, "node-b")
        .await
        .expect("other placement")
        .is_none());
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(
        job.result_ref,
        Some(format!(
            "{}:{key}:{witness}",
            if proof == SoundtrackProof::Packets {
                "pkt1"
            } else {
                "thd1"
            }
        ))
    );
    let (state, result): (String, Option<String>) = db
        .query_row(
            "SELECT state,result_ref FROM background_job_waiters WHERE job_id=?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("waiter");
    assert_eq!((state.as_str(), result), ("succeeded", job.result_ref));
}

#[tokio::test]
async fn whole_file_subtitle_retirement_fences_legacy_jobs_and_keeps_other_work() {
    let dir = tempfile::tempdir().expect("owned database directory");
    let path = dir.path().join("jobs.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(path).expect("fixture connection");
    let mut ids = Vec::new();
    let advanced = JobPayload::SubtitleTranscribe {
        file_id: 1,
        audio_index: 0,
        source_size: 100,
        source_mtime: 1,
        language: "en".into(),
        model_sha256: "b".repeat(64),
        pipeline_digest: "c".repeat(64),
    };
    let managed = JobPayload::SubtitleTranscribeManaged {
        file_id: 1,
        audio_index: 0,
        source_size: 100,
        source_mtime: 1,
        language: "en".into(),
        model_sha256: "b".repeat(64),
        pipeline_digest: "c".repeat(64),
        profile: super::background_jobs_transcription::ManagedProfile {
            model_id: "base.en".into(),
            catalog_revision: "legacy-catalog".into(),
            adapter_contract: "legacy-adapter".into(),
        },
    };
    for (n, historical) in [Some(advanced), Some(managed), None]
        .into_iter()
        .enumerate()
    {
        let mut job = enqueue(1000);
        job.dedupe_key = format!("owned-legacy-fixture:{n}");
        let id = job.id.clone();
        store.enqueue_job(job).await.expect("seed candidate");
        if n == 1 {
            let row = store
                .background_job(&id)
                .await
                .expect("read row")
                .expect("row exists");
            let _ = claimed(&store, claim(&id, row.revision, 1001)).await;
        }
        if let Some(payload) = historical {
            let raw = serde_json::to_string(&payload).expect("historical payload");
            let kind = serde_json::to_value(payload.kind()).expect("historical job kind");
            let kind = kind.as_str().expect("string job kind");
            db.execute(
                "UPDATE background_jobs SET kind=?1,payload_json=?2 WHERE id=?3",
                rusqlite::params![kind, raw, id],
            )
            .expect("install historical job schema");
        }
        ids.push(id);
    }
    assert!(store
        .supersede_whole_file_subtitle_jobs(1002)
        .await
        .expect("retire"));
    for (id, expected) in
        ids.iter()
            .zip([JobState::Cancelled, JobState::Cancelling, JobState::Queued])
    {
        let row = store
            .background_job(id)
            .await
            .expect("read row")
            .expect("row exists");
        assert_eq!(row.state, expected);
        if expected != JobState::Queued {
            assert_eq!(row.last_error_code.as_deref(), Some("superseded"));
        }
        if expected == JobState::Cancelling {
            assert!(
                row.token.is_some(),
                "physical reader retains its cleanup fence"
            );
        }
    }
    assert!(!store
        .supersede_whole_file_subtitle_jobs(1003)
        .await
        .expect("repeat"));
    store
        .maintain_translation_cache(1004)
        .await
        .expect("ordinary cache maintenance");
    let running = store
        .background_job(&ids[1])
        .await
        .expect("read retained job")
        .expect("job");
    assert_eq!(running.state, JobState::Cancelling);
    assert!(running.token.is_some());
}

#[tokio::test]
async fn completed_job_with_unreleased_reader_keeps_origin_and_raises_recovery_gauge() {
    use super::MetricsStore;
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("jobs.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(path).expect("fixture connection");
    let job = enqueue(1000);
    let id = job.id.clone();
    store.enqueue_job(job).await.expect("accepted");
    db.execute(
        "UPDATE background_jobs SET state='succeeded' WHERE id=?1",
        [&id],
    )
    .expect("completed work");
    // Its reader's lease expired at 2 s; nothing has collected it.
    db.execute("INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
        VALUES ('job:'||?1||':1','job',?1,1,'previous-worker','{\"kind\":\"job\",\"job_kind\":\"fragment_index_build\"}','[\"source_io\"]','active',1000,1000,2000)",rusqlite::params![id]).expect("an uncollected lease");
    let holders = store
        .source_io_holders(3000)
        .await
        .expect("source observations");
    let held = holders
        .iter()
        .find(|h| h.work_id == id)
        .expect("reported even with no running job");
    assert_eq!(held.origin_node_id.as_deref(), Some("previous-worker"));
    assert_eq!(
        held.origin_job_kind.as_deref(),
        Some("fragment_index_build")
    );
    assert_eq!(held.origin_job_state.as_deref(), Some("succeeded"));
    assert_eq!(held.phase.as_deref(), Some("cleanup_pending"));
    assert_eq!(
        held.counts_against.as_deref(),
        Some("unrooted"),
        "within its grace"
    );
    let metrics = store
        .prometheus_store_snapshot("observer", 100)
        .await
        .expect("sample");
    assert_eq!(metrics.background_jobs.source_io_reservations, 0);
    assert_eq!(
        metrics.background_jobs.source_recovery_pending, 0,
        "inside the grace plus a sweep tick the collection is still on its way"
    );
    // Still present 180 s after its expiry: the sweep is not running.
    let metrics = store
        .prometheus_store_snapshot("observer", 183)
        .await
        .expect("sample");
    assert_eq!(metrics.background_jobs.source_recovery_pending, 1);
}

#[tokio::test]
async fn processing_counts_terminal_attempts_by_worker_and_finish_time() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("processing.db");
    let store = SqliteStore::open(&path).expect("store");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    let now = 400_000;
    let after = now - JOB_PROCESSING_WINDOW_MS;
    for (node, outcome, finished) in [
        ("a", "succeeded", after),
        ("a", "succeeded", after + 1),
        ("b", "succeeded", now),
        ("a", "failed", now),
        ("b", "succeeded", now + 1),
        ("c", "retry", now),
        ("c", "yielded", now),
        ("c", "cancelled", now),
        ("c", "lease_expired", now),
    ] {
        let mut request = enqueue(1);
        request.dedupe_key.clone_from(&request.id);
        let id = request.id.clone();
        store.enqueue_job(request).await.expect("seed job");
        connection
            .execute(
                "INSERT INTO background_job_attempts
                (job_id, fence, claim_id, owner_node_id, owner_boot_id,
                 started_at_ms, resolve_until_ms, finished_at_ms, outcome)
             VALUES (?1, 1, ?1, ?2, 'boot', 1, 120001, ?3, ?4)",
                rusqlite::params![id, node, finished, outcome],
            )
            .expect("seed attempt");
    }
    assert_eq!(
        store.recent_job_completions(now).await.expect("processing"),
        vec![
            NodeJobCompletions {
                node_id: "a".into(),
                succeeded: 1,
                failed: 1
            },
            NodeJobCompletions {
                node_id: "b".into(),
                succeeded: 1,
                failed: 0
            },
        ]
    );
}

#[tokio::test]
async fn overdue_manual_counts_only_library_work_due_for_five_minutes() {
    use super::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use super::LibraryStore;
    use crate::domain::{LibraryKind, NewLibrary};

    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("overdue.db");
    let store = SqliteStore::open(&path).expect("store");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("library");
    let request = |input, now_ms| NewLibraryWork {
        request_id: uuid::Uuid::new_v4().to_string(),
        library_id: library.id,
        input,
        now_ms,
    };
    let full = |refresh, trigger| LibraryWorkInput::Full { refresh, trigger };
    let started = 400_000;
    let due = started + JOB_PROCESSING_WINDOW_MS;
    let scheduled = request(full(false, LibraryTrigger::Scheduled), 1);
    let EnqueueOutcome::Accepted { job_id: scan, .. } = store
        .enqueue_library_work(scheduled)
        .await
        .expect("scheduled scan")
    else {
        panic!("expected new scheduled scan")
    };
    let manual = request(full(false, LibraryTrigger::Manual), started);
    let manual_id = manual.request_id.clone();
    let outcome = store
        .enqueue_library_work(manual)
        .await
        .expect("manual scan");
    assert!(matches!(outcome, EnqueueOutcome::Accepted { job_id, .. } if job_id == scan));
    let refresh = request(full(true, LibraryTrigger::Manual), started);
    let EnqueueOutcome::Accepted {
        job_id: refresh_id, ..
    } = store
        .enqueue_library_work(refresh)
        .await
        .expect("manual refresh")
    else {
        panic!("expected new manual refresh")
    };
    let counts = |rows: Vec<JobCount>| {
        rows.into_iter()
            .map(|row| (row.kind, row.overdue_manual))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = counts(store.job_counts(due - 1).await.expect("before cutoff"));
    assert_eq!(
        before["library_scan"], 0,
        "the manual click cannot inherit the scheduled wait"
    );
    assert_eq!(before["metadata_refresh"], 0);
    let at = counts(store.job_counts(due).await.expect("at cutoff"));
    assert_eq!(at["library_scan"], 1);
    assert_eq!(at["metadata_refresh"], 1);

    store
        .cancel_waiter(CancelWaiter {
            scope: "library".into(),
            request_id: manual_id,
            now_ms: due,
        })
        .await
        .expect("cancel manual interest");
    let targeted = request(
        LibraryWorkInput::Targeted {
            path: "new/movie.mkv".into(),
            ids: None,
            book: None,
            correlation_id: None,
            source: None,
        },
        due,
    );
    store
        .enqueue_library_work(targeted)
        .await
        .expect("targeted request");
    let connection = rusqlite::Connection::open(path).expect("fixture connection");
    connection
        .execute(
            "UPDATE background_jobs SET not_before_ms = ?1 WHERE id = ?2",
            rusqlite::params![due + 1, refresh_id],
        )
        .expect("defer refresh");
    let later = counts(
        store
            .job_counts(due + JOB_PROCESSING_WINDOW_MS - 1)
            .await
            .expect("fresh targeted request"),
    );
    assert_eq!(
        later["library_scan"], 0,
        "only a cancelled manual request is old enough"
    );
    let after = counts(
        store
            .job_counts(due + JOB_PROCESSING_WINDOW_MS)
            .await
            .expect("aged targeted request"),
    );
    assert_eq!(after["library_scan"], 1);
    assert_eq!(
        after["metadata_refresh"], 0,
        "refresh has been eligible for less than five minutes"
    );
}

#[tokio::test]
async fn background_job_claim_resource_lookup_does_not_scan_settled_history() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("claim-cost.db");
    let store = SqliteStore::open(&path).expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    // The incident had almost 9,000 retained jobs. A point claim must not
    // materialize the whole resource view twice while holding the Raft writer.
    connection
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<9000)
             INSERT INTO background_jobs (id, kind, payload_version, payload_json,
                 dedupe_key, priority, state, fence, revision, not_before_ms,
                 created_at_ms, updated_at_ms)
             SELECT 'history-'||i, kind, payload_version, payload_json,
                 'history-'||i, priority, 'succeeded', 1, 1, 1000, 1000, 1000
             FROM n, background_jobs WHERE id=?1",
            [&request.id],
        )
        .expect("retained history");
    use super::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use super::LibraryStore;
    use crate::domain::{LibraryKind, NewLibrary};
    let library = store
        .create_library(&NewLibrary {
            name: "Scan".into(),
            paths: vec!["/scan".into()],
            kind: LibraryKind::Movies,
            anime: false,
        })
        .await
        .expect("library");
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_library_work(NewLibraryWork {
            request_id: "manual".into(),
            library_id: library.id,
            input: LibraryWorkInput::Full {
                refresh: false,
                trigger: LibraryTrigger::Manual,
            },
            now_ms: 1000,
        })
        .await
        .expect("manual scan")
    else {
        panic!("expected new scan")
    };
    assert!(store
        .advertise_library_turn(
            &job_id,
            0,
            "node-a",
            &library.paths,
            LibraryTurnCapacity::Available,
            1001
        )
        .await
        .expect("advertise"));
    let mut statement = connection
        .prepare(&format!("{CLAIM_SQL} RETURNING {JOB_JSON}"))
        .expect("claim statement");
    let attempt = claim(&request.id, 0, 1_002);
    let body = serde_json::to_string(&attempt).expect("claim body");
    assert!(statement
        .query([body])
        .expect("competing claim")
        .next()
        .expect("result")
        .is_none());
    let steps = statement.reset_status(rusqlite::StatementStatus::FullscanStep);
    assert!(
        steps < 512,
        "contending with a manual scan read unrelated history: {steps} steps"
    );

    let attempt = claim(&request.id, 0, 8_002);
    let body = serde_json::to_string(&attempt).expect("claim body");
    let rows = statement
        .query_map([body], |row| row.get::<_, String>(0))
        .expect("execute claim")
        .collect::<Result<Vec<_>, _>>()
        .expect("claim rows");
    assert_eq!(rows.len(), 1, "the claim must still acquire its resources");
    let fullscan_steps = statement.get_status(rusqlite::StatementStatus::FullscanStep);
    assert!(
        fullscan_steps < 512,
        "a single claim scanned unrelated history: {fullscan_steps} steps"
    );
    let job: BackgroundJob = serde_json::from_str(&rows[0]).expect("claimed job");
    assert_eq!(job.id, request.id);
    assert_eq!(job.state, JobState::Running);
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM background_job_reservations WHERE job_id=?1",
                [&request.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("reserved resources"),
        1
    );
}

#[tokio::test]
async fn background_jobs_dedupe_and_request_identity_are_distinct() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    let original = store.enqueue_job(request.clone()).await.expect("enqueue");
    assert!(
        matches!(original, EnqueueOutcome::Accepted { ref job_id, .. } if job_id == &request.id)
    );
    let repeated = store.enqueue_job(request.clone()).await.expect("repeat");
    assert!(
        matches!(repeated, EnqueueOutcome::Existing { ref job_id, .. } if job_id == &request.id)
    );
    let mut second = enqueue(1_001);
    let joined = store.enqueue_job(second.clone()).await.expect("join");
    assert!(matches!(joined, EnqueueOutcome::Accepted { ref job_id, .. } if job_id == &request.id));
    second.request.request_digest = "c".repeat(64);
    assert!(matches!(
        store.enqueue_job(second).await.expect("conflict"),
        EnqueueOutcome::Conflict
    ));
    let page = store
        .list_jobs(JobQuery {
            node_id: None,
            state: None,
            kind: None,
            after_id: None,
            limit: 100,
        })
        .await
        .expect("page");
    assert_eq!(page.jobs.len(), 1);
}

#[tokio::test]
async fn background_jobs_replayed_claim_never_advances_fence_or_changes_boot() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let first = claim(&request.id, 0, 1_000);
    let initial = claimed(&store, first.clone()).await;
    let repeated = claimed(&store, first.clone()).await;
    assert_eq!(initial.token, repeated.token);
    let mut restarted = first;
    restarted.boot_id = uuid::Uuid::new_v4().to_string();
    assert!(matches!(
        store.claim_job(restarted).await.expect("old boot"),
        ClaimOutcome::ExpiredOrPruned
    ));
}

#[tokio::test]
async fn background_jobs_cancellation_wins_renewal_and_rejects_new_interest() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let first = claim(&request.id, 0, 1_000);
    let token = claimed(&store, first.clone()).await.token.expect("token");
    let cancelled = store
        .cancel_job(CancelJob {
            job_id: request.id.clone(),
            now_ms: 2_000,
        })
        .await
        .expect("cancel")
        .expect("row");
    assert_eq!(cancelled.state, JobState::Cancelling);
    let renewed = store
        .renew_jobs(RenewJobs {
            tokens: vec![token.clone()],
            now_ms: 2_001,
        })
        .await
        .expect("renew");
    assert!(matches!(renewed[0], RenewOutcome::LostOwnership { .. }));
    assert!(matches!(
        store.enqueue_job(enqueue(2_001)).await.expect("join"),
        EnqueueOutcome::JobCancelling { .. }
    ));
    let cleanup = store
        .resolve_claim(ResolveClaim {
            job_id: request.id.clone(),
            node_id: first.node_id,
            boot_id: first.boot_id,
            claim_id: first.claim_id,
            fence: Some(token.fence),
            dispatched_at_ms: 1_000,
            now_ms: 2_001,
        })
        .await
        .expect("resolve");
    let ClaimResolution::CancelRequested { cleanup_token } = cleanup else {
        panic!("cleanup token")
    };
    let settled = store
        .settle_job(SettleJob {
            token: cleanup_token,
            settlement: JobSettlement::Cancel,
            now_ms: 2_002,
        })
        .await
        .expect("settle");
    assert!(settled);
    let settled = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(settled.state, JobState::Cancelled);
}

#[tokio::test]
async fn background_jobs_priority_edits_preserve_renewal_and_takeover_rejects_old_owner() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let initial = claimed(&store, claim(&request.id, 0, 1_000)).await;
    let initial_token = initial.token.expect("token");
    let mut foreground = enqueue(2_000);
    foreground.priority = 3;
    store
        .enqueue_job(foreground)
        .await
        .expect("higher priority");
    let renewed = store
        .renew_jobs(RenewJobs {
            tokens: vec![initial_token.clone()],
            now_ms: 2_000,
        })
        .await
        .expect("renew");
    let RenewOutcome::Renewed { token } = &renewed[0] else {
        panic!("priority cannot invalidate ownership")
    };
    let successor = claimed(&store, claim(&request.id, token.revision, 32_001)).await;
    assert!(successor.fence > token.fence);
    let stale = store
        .settle_job(SettleJob {
            token: token.clone(),
            settlement: JobSettlement::Fail {
                error_code: "old_owner".to_owned(),
            },
            now_ms: 32_002,
        })
        .await
        .expect("stale settlement");
    assert!(!stale);
}

#[tokio::test]
async fn background_jobs_reservations_bound_distinct_jobs_and_yield_releases_capacity() {
    let store = SqliteStore::open_in_memory().expect("store");
    // This unrooted fixture uses one maintenance reader under the generic
    // source_io fallback, plus the spare slot for live demand.
    super::SettingsStore::put_setting(&store, super::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
        .await
        .expect("source readers per root");
    let mut tokens = Vec::new();
    let mut third = None;
    for index in 0..3 {
        let mut request = enqueue(1_000);
        request.dedupe_key = format!("fragment:{index}");
        reads_other_bytes(&mut request, &index.to_string());
        if index == 1 {
            request.request.scope = "playback-artifact".to_owned();
            request.request.consumer_kind = "playback_fragment".to_owned();
            request.request.target_node_id = Some("node-a".to_owned());
            request.request.deadline_ms = Some(10_000);
        }
        store.enqueue_job(request.clone()).await.expect("enqueue");
        let attempt = claim(&request.id, 0, 1_000);
        if index < 2 {
            tokens.push(claimed(&store, attempt).await.token.expect("token"));
        } else {
            third = Some(attempt);
        }
    }
    let third = third.expect("third claim");
    assert!(matches!(
        store.claim_job(third.clone()).await.expect("full"),
        ClaimOutcome::Contended
    ));
    store
        .settle_job(SettleJob {
            token: tokens.remove(0),
            settlement: JobSettlement::Yield {
                error_code: None,
                checkpoint: None,
                not_before_ms: 10_000,
            },
            now_ms: 2_000,
        })
        .await
        .expect("yield");
    let job = claimed(
        &store,
        ClaimJob {
            now_ms: 2_001,
            dispatched_at_ms: 2_001,
            ..third
        },
    )
    .await;
    assert_eq!(job.fence, 1);
}

#[cfg(feature = "hiqlite-store")]
#[test]
fn background_jobs_sql_is_valid_for_replicated_execution() {
    use super::background_jobs::{CLAIM_SQL, ENQUEUE_SQL, JOB_JSON, SCHEMA};
    for sql in [
        SCHEMA.to_owned(),
        ENQUEUE_SQL.to_owned(),
        format!("{CLAIM_SQL} RETURNING {JOB_JSON} AS result_json"),
    ] {
        super::hiqlite::validate_sql(&sql).expect("replicated SQL");
    }
}

#[tokio::test]
async fn background_jobs_one_cancelled_waiter_does_not_revoke_another_interest() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let second = enqueue(1_001);
    store.enqueue_job(second.clone()).await.expect("join");
    let job = claimed(&store, claim(&request.id, 0, 1_002)).await;
    store
        .cancel_waiter(CancelWaiter {
            scope: request.request.scope,
            request_id: request.request.request_id,
            now_ms: 1_003,
        })
        .await
        .expect("detach");
    let renewal = store
        .renew_jobs(RenewJobs {
            tokens: vec![job.token.expect("token")],
            now_ms: 1_004,
        })
        .await
        .expect("renew");
    assert!(matches!(renewal[0], RenewOutcome::Renewed { .. }));
    assert!(matches!(
        store.enqueue_job(second).await.expect("receipt"),
        EnqueueOutcome::Existing {
            cancelled: false,
            ..
        }
    ));
}

#[tokio::test]
async fn background_jobs_twenty_yields_compact_history_without_spending_failure_budget() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let mut revision = 0;
    for index in 0..20 {
        let now_ms = 1_000 + index * 180_000;
        let job = claimed(&store, claim(&request.id, revision, now_ms)).await;
        assert_eq!(job.fence, index + 1);
        let settled = store
            .settle_job(SettleJob {
                token: job.token.expect("token"),
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: now_ms + 1,
                },
                now_ms: now_ms + 1,
            })
            .await
            .expect("yield");
        assert!(settled);
        let settled = store
            .background_job(&request.id)
            .await
            .expect("read")
            .expect("job");
        assert_eq!(settled.failed_attempts, 0);
        revision = settled.revision;
        store.maintain_jobs(now_ms + 2).await.expect("upkeep");
    }
    store.maintain_jobs(4_000_000).await.expect("final upkeep");
    let final_job = claimed(&store, claim(&request.id, revision, 4_000_001)).await;
    assert_eq!(final_job.fence, 21);
    assert_eq!(final_job.failed_attempts, 0);
    assert_eq!(final_job.yield_count, 4);
}

#[tokio::test]
async fn background_jobs_expired_cancellation_is_reaped_and_empty_queue_needs_no_write() {
    let store = SqliteStore::open_in_memory().expect("store");
    assert!(!store.maintain_jobs(1_000).await.expect("idle"));
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    claimed(&store, claim(&request.id, 0, 1_000)).await;
    store
        .cancel_job(CancelJob {
            job_id: request.id,
            now_ms: 2_000,
        })
        .await
        .expect("cancel");
    assert!(store.maintain_jobs(31_001).await.expect("reap"));
    let page = store
        .list_jobs(JobQuery {
            node_id: None,
            state: None,
            kind: None,
            after_id: None,
            limit: 100,
        })
        .await
        .expect("page");
    assert_eq!(page.jobs[0].state, JobState::Cancelled);
    assert!(page.jobs[0].token.is_none());
    assert!(!store.maintain_jobs(31_002).await.expect("idle again"));
}

#[tokio::test]
async fn background_jobs_receipts_survive_seven_days_and_domain_identity_outlives_details() {
    for retain_identity in [false, true] {
        let store = SqliteStore::open_in_memory().expect("store");
        let mut request = enqueue(1_000);
        request.request.retain_identity = retain_identity;
        store.enqueue_job(request.clone()).await.expect("enqueue");
        store
            .cancel_job(CancelJob {
                job_id: request.id.clone(),
                now_ms: 2_000,
            })
            .await
            .expect("cancel");
        store
            .maintain_jobs(REQUEST_RETENTION_MS)
            .await
            .expect("before expiry");
        assert!(matches!(
            store.enqueue_job(request.clone()).await.expect("retained"),
            EnqueueOutcome::Existing {
                cancelled: true,
                ..
            }
        ));
        let after_expiry = REQUEST_RETENTION_MS + 2_001;
        store
            .maintain_jobs(after_expiry)
            .await
            .expect("retire details");
        let page = store
            .list_jobs(JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 100,
            })
            .await
            .expect("page");
        assert!(page.jobs.is_empty());
        request.id = uuid::Uuid::new_v4().to_string();
        request.now_ms = after_expiry;
        let repeated = store.enqueue_job(request).await.expect("after retention");
        if retain_identity {
            assert!(matches!(
                repeated,
                EnqueueOutcome::Existing {
                    cancelled: true,
                    ..
                }
            ));
        } else {
            assert!(matches!(repeated, EnqueueOutcome::Accepted { .. }));
        }
    }
}

#[tokio::test]
async fn background_jobs_discovery_lease_advances_with_every_admission_verdict() {
    use crate::cluster::coordination::{unix_ms, LeaseClaim};
    use crate::store::CoordinationStore;
    let store = SqliteStore::open_in_memory().expect("store");
    let now = unix_ms().expect("clock");
    let LeaseClaim::Acquired(lease) = store
        .acquire_lease("candidate:test", "node-a", now, now + 90_000)
        .await
        .expect("lease")
    else {
        panic!("lease held")
    };
    let request = enqueue(now);
    let replacement = lease.publication_successor().expect("replacement");
    assert!(matches!(
        store
            .enqueue_job_fenced(request.clone(), lease.clone(), replacement.clone())
            .await
            .expect("admission"),
        EnqueueOutcome::Accepted { .. }
    ));
    assert!(matches!(
        store
            .enqueue_job_fenced(request.clone(), lease, replacement.clone())
            .await,
        Err(crate::error::StoreError::FenceRejected { .. })
    ));
    let third = replacement.publication_successor().expect("replacement");
    assert!(matches!(
        store
            .enqueue_job_fenced(request.clone(), replacement, third.clone())
            .await
            .expect("receipt"),
        EnqueueOutcome::Existing { .. }
    ));
    let mut collision = request;
    collision.request.request_digest = "d".repeat(64);
    let fourth = third.publication_successor().expect("replacement");
    assert!(matches!(
        store
            .enqueue_job_fenced(collision, third, fourth.clone())
            .await
            .expect("conflict"),
        EnqueueOutcome::Conflict
    ));
    let mut next = enqueue(now);
    next.dedupe_key = "fragment:2".into();
    assert!(matches!(
        store
            .enqueue_job_fenced(
                next,
                fourth.clone(),
                fourth.publication_successor().expect("replacement")
            )
            .await
            .expect("next admission"),
        EnqueueOutcome::Accepted { .. }
    ));
}

#[tokio::test]
async fn background_jobs_unknown_payloads_remain_visible_and_cancellable() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    QueueSql::queue_sql(
        &store,
        "UPDATE background_jobs SET payload_version = 2,
        payload_json = '{\"kind\":\"future_operation\",\"future_field\":true}'
        WHERE id = json_extract($1, '$.id')"
            .into(),
        serde_json::json!({"id": request.id}).to_string(),
        true,
        true,
    )
    .await
    .expect("newer writer");
    let job = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("visible");
    assert_eq!(job.payload["kind"], "future_operation");
    assert!(job.supported_payload().is_err());
    assert!(matches!(
        store
            .claim_job(claim(&request.id, 0, 1_000))
            .await
            .expect("claim"),
        ClaimOutcome::Unsupported
    ));
    assert_eq!(
        store
            .cancel_job(CancelJob {
                job_id: request.id,
                now_ms: 1_001
            })
            .await
            .expect("cancel")
            .expect("job")
            .state,
        JobState::Cancelled
    );
}

#[tokio::test]
async fn background_jobs_repeated_crashes_exhaust_budget_without_automatic_reset() {
    let store = SqliteStore::open_in_memory().expect("store");
    // Each crashed attempt's lease still charges its grace; this unrooted
    // fixture uses a high fallback limit so the attempt budget stays in focus.
    super::SettingsStore::put_setting(&store, super::keys::JOB_SOURCE_READERS_PER_ROOT, "16")
        .await
        .expect("source readers per root");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    for crash in 0..5 {
        let job = claimed(
            &store,
            claim(&request.id, crash, 1_000 + crash * JOB_LEASE_MS),
        )
        .await;
        assert_eq!(job.failed_attempts, crash);
    }
    let now_ms = 1_000 + 5 * JOB_LEASE_MS;
    assert!(matches!(
        store
            .claim_job(claim(&request.id, 5, now_ms))
            .await
            .expect("bounded retry"),
        ClaimOutcome::Contended
    ));
    store.maintain_jobs(now_ms).await.expect("upkeep");
    let job = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.failed_attempts, 5);
    assert!(matches!(
        store.enqueue_job(request).await.expect("repeat request"),
        EnqueueOutcome::Existing { .. }
    ));
}

#[tokio::test]
async fn background_jobs_fragment_retry_keeps_its_window_history_and_configured_limit() {
    use crate::content_analysis::{
        IndexDiagnostic, IndexFailureCode, INDEX_RETRY_BASE_MS, INDEX_RETRY_WINDOW_MS,
    };
    use crate::store::SettingsStore;
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(super::keys::ANALYSIS_MAX_ATTEMPTS, "2")
        .await
        .expect("policy");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let job = claimed(&store, claim(&request.id, 0, 1_000)).await;
    assert_eq!(job.attempt_limit, 2);
    let retry = store
        .fail_fragment_job(FragmentJobFailure {
            token: job.token.expect("token"),
            code: IndexFailureCode::IndexBudgetExceeded,
            transient_allowlisted: false,
            diagnostic: IndexDiagnostic::default(),
            now_ms: 1_001,
        })
        .await
        .expect("failure");
    assert!(retry);
    let retry = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(retry.state, JobState::Queued);
    assert_eq!(retry.not_before_ms, 1_001 + INDEX_RETRY_BASE_MS);
    assert_eq!(retry.retry_deadline_ms, 1_001 + INDEX_RETRY_WINDOW_MS);
    let second = claimed(
        &store,
        claim(&request.id, retry.revision, retry.not_before_ms),
    )
    .await;
    let failed = store
        .fail_fragment_job(FragmentJobFailure {
            token: second.token.expect("token"),
            code: IndexFailureCode::IndexBudgetExceeded,
            transient_allowlisted: false,
            diagnostic: IndexDiagnostic::default(),
            now_ms: retry.not_before_ms + 1,
        })
        .await
        .expect("second failure");
    assert!(failed);
    let failed = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(failed.state, JobState::Failed);
    assert_eq!(failed.last_error_code.as_deref(), Some("attempt_limit"));
    assert_eq!(
        failed.attempt_errors,
        "index_budget_exceeded,index_budget_exceeded"
    );
    assert_eq!(failed.retry_deadline_ms, retry.retry_deadline_ms);
    let diagnostic =
        IndexDiagnostic::decode_bounded(&failed.index_diagnostic_json).expect("bounded diagnostic");
    assert_eq!(diagnostic.claim_fence, 2);
    assert_eq!(diagnostic.attempt, 2);
    assert!(!diagnostic.retryable);
}

#[tokio::test]
async fn fragment_interests_keep_independent_budgets_when_joining_a_retry() {
    use super::SettingsStore;
    use crate::content_analysis::{IndexDiagnostic, IndexFailureCode};
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(super::keys::ANALYSIS_MAX_ATTEMPTS, "2")
        .await
        .expect("limit");
    let first = enqueue(1_000);
    store.enqueue_job(first.clone()).await.expect("first");
    let mut now_ms = 1_000;
    for execution in 0..3 {
        let current = store
            .background_job(&first.id)
            .await
            .expect("read")
            .expect("job");
        now_ms = now_ms.max(current.not_before_ms);
        if execution == 1 {
            let later = enqueue(now_ms);
            assert!(
                matches!(store.enqueue_job(later).await.expect("join retry"),
                EnqueueOutcome::Accepted { ref job_id, .. } if job_id == &first.id)
            );
        }
        let job = claimed(&store, claim(&first.id, current.revision, now_ms)).await;
        assert!(store
            .fail_fragment_job(FragmentJobFailure {
                token: job.token.expect("token"),
                code: IndexFailureCode::IndexBudgetExceeded,
                transient_allowlisted: false,
                diagnostic: IndexDiagnostic::default(),
                now_ms: now_ms + 1,
            })
            .await
            .expect("failure"));
        let page = store
            .job_waiters(WaiterQuery {
                job_id: first.id.clone(),
                after: None,
                limit: 100,
            })
            .await
            .expect("ledgers");
        let original = page
            .waiters
            .iter()
            .find(|w| w.request_id == first.request.request_id)
            .expect("original");
        if execution == 1 {
            assert_eq!(original.state, "failed");
            assert_eq!(original.failed_attempts, 2);
            let later = page
                .waiters
                .iter()
                .find(|w| w.request_id != first.request.request_id)
                .expect("later");
            assert_eq!(later.state, "pending");
            assert_eq!(later.failed_attempts, 1);
            assert_eq!(
                store
                    .background_job(&first.id)
                    .await
                    .expect("read")
                    .expect("job")
                    .state,
                JobState::Queued
            );
        }
        if execution == 2 {
            assert!(page
                .waiters
                .iter()
                .all(|w| w.state == "failed" && w.failed_attempts == 2));
            let terminal = store
                .background_job(&first.id)
                .await
                .expect("read")
                .expect("job");
            assert_eq!(
                terminal.failed_attempts, 3,
                "execution totals are not a consumer's budget"
            );
            assert_eq!(terminal.state, JobState::Failed);
        }
    }
}

#[tokio::test]
async fn fragment_takeover_charges_only_due_interests_and_keeps_fresh_budget() {
    use super::SettingsStore;
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(super::keys::ANALYSIS_MAX_ATTEMPTS, "1")
        .await
        .expect("limit");
    let first = enqueue(1_000);
    store.enqueue_job(first.clone()).await.expect("enqueue");
    let owner = claimed(&store, claim(&first.id, 0, 1_000)).await;
    let mut later = enqueue(2_000);
    later.not_before_ms = 32_000;
    store
        .enqueue_job(later.clone())
        .await
        .expect("future interest");
    let successor = claimed(&store, claim(&first.id, owner.revision, 32_000)).await;
    assert_eq!(successor.failed_attempts, 1);
    let interests = store
        .job_waiters(WaiterQuery {
            job_id: first.id.clone(),
            after: None,
            limit: 100,
        })
        .await
        .expect("ledgers");
    let original = interests
        .waiters
        .iter()
        .find(|w| w.request_id == first.request.request_id)
        .expect("original");
    assert_eq!(
        (original.state.as_str(), original.failed_attempts),
        ("failed", 1)
    );
    let fresh = interests
        .waiters
        .iter()
        .find(|w| w.request_id == later.request.request_id)
        .expect("fresh");
    assert_eq!(
        (fresh.state.as_str(), fresh.failed_attempts),
        ("pending", 0)
    );
    store
        .maintain_jobs(63_000)
        .await
        .expect("last abandoned owner");
    let terminal = store
        .background_job(&first.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(terminal.state, JobState::Failed);
    let interests = store
        .job_waiters(WaiterQuery {
            job_id: first.id,
            after: None,
            limit: 100,
        })
        .await
        .expect("ledgers");
    assert!(interests
        .waiters
        .iter()
        .all(|w| w.state == "failed" && w.failed_attempts == 1));
}

#[tokio::test]
async fn fragment_cancelled_due_interest_does_not_schedule_future_interest_early() {
    let store = SqliteStore::open_in_memory().expect("store");
    let first = enqueue(1_000);
    store.enqueue_job(first.clone()).await.expect("enqueue");
    let mut later = enqueue(2_000);
    later.not_before_ms = 90_000;
    store.enqueue_job(later).await.expect("future interest");
    store
        .cancel_waiter(CancelWaiter {
            scope: first.request.scope,
            request_id: first.request.request_id,
            now_ms: 3_000,
        })
        .await
        .expect("cancel");
    let job = store
        .background_job(&first.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(job.state, JobState::Queued);
    assert_eq!(job.not_before_ms, 90_000);
    assert!(store
        .job_candidates(CandidateQuery {
            node_id: "node-a".into(),
            kinds: vec![JobKind::FragmentIndexBuild],
            now_ms: 4_000,
            after: None,
            limit: 100,
            admissible_only: false,
        })
        .await
        .expect("candidates")
        .jobs
        .is_empty());
}

#[tokio::test]
async fn background_jobs_global_history_pressure_preserves_resolution_and_restores_progress() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("pressure.db");
    let store = SqliteStore::open(&path).expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    // Reproduce 2,500 accepted non-expiring interests with 16 prior yields
    // each. Seed historical rows in one transaction rather than 40,000 RPCs.
    let transaction = connection.unchecked_transaction().expect("transaction");
    transaction
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2499)
        INSERT INTO background_jobs (id, kind, payload_version, payload_json, dedupe_key, priority,
            state, fence, revision, not_before_ms, created_at_ms, updated_at_ms)
        SELECT 'pressure-'||i, kind, payload_version, payload_json, 'pressure-'||i, priority,
            'queued', 16, 32, 1000, 1000, 1000 FROM n, background_jobs WHERE id=?1",
            [&request.id],
        )
        .expect("jobs");
    transaction
        .execute(
            "INSERT INTO background_job_waiters
        (request_scope, request_id, request_digest, job_id, consumer_kind, consumer_ref, priority,
         state, receipt_expires_ms, created_at_ms, updated_at_ms)
        SELECT 'internal:pressure', id, ?2, id, 'analysis', id, 1, 'pending', 604801000, 1000, 1000
        FROM background_jobs WHERE id != ?1",
            rusqlite::params![request.id, "b".repeat(64)],
        )
        .expect("interests");
    transaction
        .execute(
            "UPDATE background_jobs SET fence=16, revision=32 WHERE id=?1",
            [&request.id],
        )
        .expect("original history fence");
    transaction.execute_batch("WITH RECURSIVE n(fence) AS (VALUES(1) UNION ALL SELECT fence+1 FROM n WHERE fence<16)
        INSERT INTO background_job_attempts
        (job_id, fence, claim_id, owner_node_id, owner_boot_id, started_at_ms, resolve_until_ms, finished_at_ms, outcome)
        SELECT id, n.fence, id||':'||n.fence, 'node-a', 'old-boot', 1000, 121000, 1001, 'yielded'
        FROM background_jobs CROSS JOIN n;").expect("40,000 attempts");
    transaction.commit().expect("commit fixture");
    assert!(matches!(
        store
            .claim_job(claim(&request.id, 32, 2000))
            .await
            .expect("full history"),
        ClaimOutcome::Contended
    ));
    assert!(!store
        .maintain_jobs(120_999)
        .await
        .expect("protect reconciliation window"));
    let count = || {
        connection
            .query_row("SELECT COUNT(*) FROM background_job_attempts", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("count")
    };
    assert_eq!(count(), MAX_ATTEMPTS as i64);
    assert!(store
        .maintain_jobs(121_001)
        .await
        .expect("pressure cleanup"));
    assert_eq!(count(), MAX_ATTEMPTS as i64 - 128, "one bounded page");
    let newest: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM background_job_attempts WHERE fence=16",
            [],
            |row| row.get(0),
        )
        .expect("newest attempts");
    assert_eq!(newest, 2500, "each job retains its newest attempt");
    let compacted: i64 = connection
        .query_row("SELECT SUM(yield_count) FROM background_jobs", [], |row| {
            row.get(0)
        })
        .expect("compacted totals");
    assert_eq!(compacted, 128, "compaction preserves lifetime counters");
    let job = claimed(&store, claim(&request.id, 32, 121_002)).await;
    assert_eq!(job.fence, 17);
    assert_eq!(job.failed_attempts, 0);
}

#[tokio::test]
async fn background_subtitles_reconcile_historical_ready_demand_without_overwriting_history() {
    use super::{ClusterFragmentIndexStore, LibraryStore, MediaStore};
    use crate::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let dir = tempfile::tempdir().expect("subtitle reconciliation fixture");
    let path = dir.path().join("subtitle-reconcile.db");
    let store = SqliteStore::open(&path).expect("subtitle reconciliation fixture");
    let library = store
        .create_library(&NewLibrary {
            name: "Subtitles".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("subtitle reconciliation fixture");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("subtitle reconciliation fixture");
    let file_id = store
        .upsert_file(item, "/media/source.mkv", 100, 1, &ProbeResult::default())
        .await
        .expect("subtitle reconciliation fixture");
    let request = store
        .enqueue_or_promote_subtitle_source(
            &super::SubtitleSourceStamp {
                file_id,
                source_size: 100,
                source_mtime: 1,
                pipeline_version: "subtitle-source-v1".into(),
            },
            "foreground",
            1_000,
        )
        .await
        .expect("subtitle reconciliation fixture")
        .expect("subtitle reconciliation fixture");
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_subtitle_job(request.clone(), 1_000)
        .await
        .expect("subtitle reconciliation fixture")
    else {
        panic!("admission")
    };
    let mut claim = claim(&job_id, 0, 1_001);
    claim.kind = JobKind::SubtitleExtract;
    let ClaimOutcome::Claimed { job } = store
        .claim_artifact_job(claim)
        .await
        .expect("subtitle reconciliation fixture")
    else {
        panic!("claim")
    };
    let token = job.token.expect("subtitle reconciliation fixture");
    let query = CandidateQuery {
        node_id: "node-b".into(),
        kinds: vec![JobKind::SubtitleExtract],
        after: None,
        now_ms: token.lease_expires_ms,
        limit: 100,
        admissible_only: false,
    };
    // A valid abandoned owner remains reclaimable; upkeep must not discard it.
    assert!(!store
        .maintain_jobs(token.lease_expires_ms)
        .await
        .expect("subtitle reconciliation fixture"));
    assert_eq!(
        store
            .job_candidates(query.clone())
            .await
            .expect("subtitle reconciliation fixture")
            .jobs
            .len(),
        1
    );
    // Reproduce historical independent publication without modifying the common
    // lease, then prove retirement preserves both the result and its history.
    let body = serde_json::json!({"request_id":request.request_id}).to_string();
    store.queue_transaction(vec![
        ("UPDATE analysis_requests SET state='ready', result_cache_key='published-source' WHERE request_id=json_extract($1,'$.request_id')".into(), body.clone()),
        ("UPDATE analysis_attempts SET phase='published', terminal_code=NULL WHERE request_id=json_extract($1,'$.request_id')".into(), body.clone()),
    ]).await.expect("subtitle reconciliation fixture");
    // Reopen the predecessor database with its old projection trigger so this
    // also exercises the SQLite upgrade, not only a fresh bootstrap.
    drop(store);
    {
        let connection =
            rusqlite::Connection::open(&path).expect("subtitle reconciliation fixture");
        crate::queue_fixture::rewind_empty_managed_subtitle_schema(&connection);
        connection
            .execute_batch(
                // Everything above v83 that a replay cannot meet twice: v90's
                // provenance column, v92's audio snapshot column, v93's Link
                // pair, and the v94/v96 tables, so the reopen is a v83 shape.
                "DROP TRIGGER background_subtitle_settled;
                ALTER TABLE dv_conversions DROP COLUMN requested_manually;
                ALTER TABLE offline_packages DROP COLUMN audio_recipe;
                ALTER TABLE network_priors DROP COLUMN link_starved_at_ms;
                ALTER TABLE network_priors DROP COLUMN link_worst_rung_height;
                DROP TABLE candidate_link_priors;
                DROP TABLE candidate_recovery;",
            )
            .expect("subtitle reconciliation fixture");
        connection
            .execute_batch(super::background_jobs_subtitle::SCHEMA)
            .expect("subtitle reconciliation fixture");
        // A literal, not `SQLITE_SCHEMA_VERSION - 1`: the fixture is the v83
        // shape, and every later migration (v84's own trigger, v85's queue
        // retention) must replay from there.
        crate::queue_fixture::remove_jellyfin_compatibility_schema(&connection);
        connection
            .pragma_update(None, "user_version", 83)
            .expect("subtitle reconciliation fixture");
    }
    let store = SqliteStore::open(&path).expect("subtitle reconciliation fixture");
    assert!(
        !store
            .maintain_jobs(2_000)
            .await
            .expect("subtitle reconciliation fixture"),
        "live owner retained"
    );
    assert!(store
        .job_candidates(query)
        .await
        .expect("subtitle reconciliation fixture")
        .jobs
        .is_empty());
    let mut retry = claim_for_subtitle(&job_id, job.revision, token.lease_expires_ms);
    retry.node_id = "node-b".into();
    assert!(!matches!(
        store
            .claim_artifact_job(retry)
            .await
            .expect("subtitle reconciliation fixture"),
        ClaimOutcome::Claimed { .. }
    ));
    assert!(store
        .maintain_jobs(token.lease_expires_ms)
        .await
        .expect("subtitle reconciliation fixture"));
    let retired = store
        .background_job(&job_id)
        .await
        .expect("subtitle reconciliation fixture")
        .expect("subtitle reconciliation fixture");
    assert_eq!(retired.state, JobState::Cancelled);
    assert!(retired.token.is_none());
    assert_eq!(
        store
            .job_attempts(&job_id)
            .await
            .expect("subtitle reconciliation fixture")[0]
            .outcome
            .as_deref(),
        Some("cancelled")
    );
    let preserved = store
        .analysis_request(&request.request_id)
        .await
        .expect("subtitle reconciliation fixture")
        .expect("subtitle reconciliation fixture");
    assert_eq!(preserved.state, "ready");
    assert_eq!(preserved.result_cache_key, "published-source");
    let rows = store.queue_sql("SELECT json_object('phase',phase,'terminal_code',terminal_code) AS result_json FROM analysis_attempts WHERE request_id=json_extract($1,'$.request_id')".into(), body, false, false).await.expect("subtitle reconciliation fixture");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&rows[0])
            .expect("subtitle reconciliation fixture"),
        serde_json::json!({"phase":"published","terminal_code":null})
    );
    assert!(
        !store
            .maintain_jobs(token.lease_expires_ms + 1)
            .await
            .expect("subtitle reconciliation fixture"),
        "idle upkeep stays read-only"
    );
}

fn claim_for_subtitle(id: &str, revision: i64, now: i64) -> ClaimJob {
    let mut request = claim(id, revision, now);
    request.kind = JobKind::SubtitleExtract;
    request
}

/// The seeded settled rows are UUID-shaped, as the job id validator requires.
fn history_id(i: usize) -> String {
    format!("00000000-0000-4000-8000-{i:012}")
}

#[tokio::test]
async fn background_jobs_settled_history_yields_to_new_work_at_the_bound() {
    // 2026-09-28: one day of embedding and subtitle work settled 10,000 jobs,
    // and from then on every enqueue — library scans, Monarr's targeted
    // scans — answered QueueFull for what would have been a week, with five
    // jobs actually running. The bound is a table bound; history must yield.
    let store = SqliteStore::open_in_memory().expect("store");
    let template = enqueue(1_000);
    store.enqueue_job(template.clone()).await.expect("enqueue");
    store
        .cancel_job(CancelJob {
            job_id: template.id.clone(),
            now_ms: 1_001,
        })
        .await
        .expect("settle the template");
    async fn count(store: &SqliteStore) -> usize {
        QueueSql::queue_sql(
            store,
            "SELECT CAST(COUNT(*) AS TEXT) FROM background_jobs WHERE $1 IS NOT NULL".into(),
            "{}".into(),
            false,
            false,
        )
        .await
        .expect("count")[0]
            .parse()
            .expect("integer")
    }
    // Settled history up to the bound, oldest first: history-1 settled at
    // 2,001 ms, history-9999 at 11,999 ms — all younger than the template.
    QueueSql::queue_sql(
        &store,
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<9999)
        INSERT INTO background_jobs (id, kind, payload_version, payload_json, dedupe_key, priority,
            state, not_before_ms, created_at_ms, updated_at_ms)
        SELECT '00000000-0000-4000-8000-'||printf('%012d', i), kind, payload_version, payload_json, 'history-'||i, priority,
            'succeeded', 1000, 1000, 2000+i FROM n, background_jobs WHERE id = json_extract($1, '$.id')"
            .into(),
        serde_json::json!({"id": template.id}).to_string(),
        true,
        true,
    )
    .await
    .expect("seed history");
    assert_eq!(count(&store).await, MAX_RETAINED_JOBS);

    let fresh = enqueue(20_000);
    assert!(
        matches!(
            store.enqueue_job(fresh.clone()).await.expect("admit"),
            EnqueueOutcome::Accepted { .. }
        ),
        "settled history must not refuse live work"
    );
    // The 128 oldest evictable rows went: the template and history-1..127.
    assert_eq!(count(&store).await, MAX_RETAINED_JOBS - MAX_PAGE_SIZE + 1);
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

    // Upkeep drains history from the 9,000 watermark, 128 per pass, then
    // goes idle without a consensus write once it is below.
    assert!(store.maintain_jobs(20_001).await.expect("pressure upkeep"));
    assert_eq!(
        count(&store).await,
        MAX_RETAINED_JOBS - 2 * MAX_PAGE_SIZE + 1
    );
    let mut passes = 0;
    while store.maintain_jobs(20_002 + passes).await.expect("upkeep") {
        passes += 1;
        assert!(passes < 16, "upkeep must converge below the watermark");
    }
    let settled_below_watermark = count(&store).await;
    assert!(settled_below_watermark < 9_000);
    assert!(settled_below_watermark >= 9_000 - MAX_PAGE_SIZE);
    assert!(store
        .background_job(&fresh.id)
        .await
        .expect("read")
        .is_some());
    assert!(!store.maintain_jobs(30_000).await.expect("idle"));
}

#[tokio::test]
async fn background_job_node_filter_precedes_pagination_and_excludes_unassigned_work() {
    let store = SqliteStore::open_in_memory().expect("store");
    let mut ids = Vec::new();
    for n in 1..=4 {
        let mut request = enqueue(1_000);
        request.id = format!("00000000-0000-4000-8000-{n:012}");
        request.dedupe_key = format!("fragment:{n}");
        // One background reader plus viewer demand can occupy the two slots.
        if n == 3 {
            request.request.consumer_kind = "playback_fragment".into();
            request.request.deadline_ms = Some(60_000);
        }
        if n == 4 {
            request.payload = JobPayload::ArtifactHydrate {
                artifact_key: "fragment:test".into(),
                target_node_id: "node-b".into(),
            };
        }
        ids.push(request.id.clone());
        store.enqueue_job(request).await.expect("enqueue");
    }
    // The first unassigned row must not consume a filtered page. Both live
    // assignments and explicit destinations belong to the selected node.
    claimed(&store, claim(&ids[1], 0, 1_000)).await;
    claimed(&store, claim(&ids[2], 0, 1_000)).await;
    let mut query = JobQuery {
        node_id: Some("node-a".into()),
        state: None,
        kind: None,
        after_id: None,
        limit: 1,
    };
    let first = store.list_jobs(query.clone()).await.expect("first");
    assert_eq!(first.jobs[0].id, ids[1]);
    query.after_id = first.next_after_id;
    let second = store.list_jobs(query).await.expect("second");
    assert_eq!(second.jobs[0].id, ids[2]);
    assert!(second.next_after_id.is_none());
    let targeted = store
        .list_jobs(JobQuery {
            node_id: Some("node-b".into()),
            state: None,
            kind: None,
            after_id: None,
            limit: 25,
        })
        .await
        .expect("destination");
    assert_eq!(targeted.jobs.len(), 1);
    assert_eq!(targeted.jobs[0].id, ids[3]);
}

#[tokio::test]
async fn scheduled_library_ticks_share_only_pending_equivalent_intents() {
    use super::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use super::LibraryStore;
    use crate::domain::{LibraryKind, NewLibrary};

    let store = SqliteStore::open_in_memory().expect("store");
    let library = store
        .create_library(&NewLibrary {
            name: "DVR".into(),
            kind: LibraryKind::Recordings,
            paths: vec!["/dvr".into()],
            anime: false,
        })
        .await
        .expect("library");
    for refresh in [false, true] {
        let input = NewLibraryWork {
            request_id: uuid::Uuid::new_v4().to_string(),
            library_id: library.id,
            input: LibraryWorkInput::Full {
                refresh,
                trigger: LibraryTrigger::Scheduled,
            },
            now_ms: 1_000,
        };
        let EnqueueOutcome::Accepted { job_id, .. } = store
            .enqueue_library_work(input.clone())
            .await
            .expect("first tick")
        else {
            panic!("first tick must queue work")
        };
        let mut next = input.clone();
        next.request_id = uuid::Uuid::new_v4().to_string();
        next.now_ms += 60_000;
        let mut peer = next.clone();
        peer.request_id = uuid::Uuid::new_v4().to_string();
        let (one, two) = tokio::join!(
            store.enqueue_library_work(next.clone()),
            store.enqueue_library_work(peer)
        );
        for outcome in [one, two] {
            assert!(
                matches!(outcome.expect("competing ticks"), EnqueueOutcome::Existing { job_id: id, .. } if id == job_id)
            );
        }
        let pending = store
            .library_work_requests(LibraryWorkQuery {
                job_id: Some(job_id.clone()),
                pending_only: true,
                limit: 256,
                ..Default::default()
            })
            .await
            .expect("pending");
        assert_eq!(pending.len(), 1, "ticks must not accumulate interests");
        assert_eq!(pending[0].request_id, input.request_id);

        let mut manual = next.clone();
        manual.request_id = uuid::Uuid::new_v4().to_string();
        manual.input = LibraryWorkInput::Full {
            refresh,
            trigger: LibraryTrigger::Manual,
        };
        assert!(matches!(
            store.enqueue_library_work(manual).await.expect("manual"),
            EnqueueOutcome::Accepted { .. }
        ));
        let pending = store
            .library_work_requests(LibraryWorkQuery {
                job_id: Some(job_id.clone()),
                pending_only: true,
                limit: 256,
                ..Default::default()
            })
            .await
            .expect("manual identity");
        assert_eq!(pending.len(), 2, "manual intent remains separate");

        let mut conflicting = input.clone();
        conflicting.input = LibraryWorkInput::Full {
            refresh: !refresh,
            trigger: LibraryTrigger::Scheduled,
        };
        assert!(matches!(
            store
                .enqueue_library_work(conflicting)
                .await
                .expect("original identity"),
            EnqueueOutcome::Conflict
        ));

        store
            .cancel_job(CancelJob {
                job_id: job_id.clone(),
                now_ms: next.now_ms + 1,
            })
            .await
            .expect("cancel queued job");
        next.now_ms += 2;
        assert!(
            matches!(store.enqueue_library_work(next).await.expect("later tick"), EnqueueOutcome::Accepted { job_id: id, .. } if id != job_id),
            "terminal scheduled receipts cannot suppress a future run"
        );
    }
}

#[test]
fn receipt_pressure_literals_match_constants() {
    let migration = super::background_jobs::RECEIPT_PRESSURE_SCHEMA;
    let needed = super::background_jobs_maintenance::MAINTENANCE_NEEDED;
    for sql in [migration, needed] {
        assert!(
            sql.contains(&format!(
                "(SELECT COUNT(*) FROM background_job_waiters) >= {WAITERS_PRESSURE}"
            )),
            "waiter pressure literal drifted from WAITERS_PRESSURE"
        );
    }
    assert!(ENQUEUE_SQL.contains(&format!(
        "(SELECT COUNT(*) FROM background_job_waiters) >= {MAX_WAITERS}"
    )));
    assert_eq!(WAITERS_PRESSURE, 15_360);
    // v86 replaces v85's maintenance trigger, so it must carry every
    // statement of that trigger; and it must be the last migration that
    // creates the trigger.
    let trigger = |source: &str| {
        let start = source
            .find("CREATE TRIGGER IF NOT EXISTS background_job_maintenance_command\n")
            .expect("maintenance trigger");
        let end = source[start..].find("\nEND;\n").expect("trigger end") + start;
        source[start..end].to_owned()
    };
    let (previous, current) = (
        trigger(super::background_jobs::RETENTION_SCHEMA),
        trigger(migration),
    );
    for line in previous
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        assert!(
            current.contains(line),
            "v85 upkeep statement missing from v86: {line}"
        );
    }
    let creators: Vec<usize> = super::sqlite::MIGRATIONS
        .iter()
        .enumerate()
        .filter(|(_, sql)| {
            sql.contains("CREATE TRIGGER IF NOT EXISTS background_job_maintenance_command")
        })
        .map(|(index, _)| index)
        .collect();
    // v129 replaces it once more, adding only the custody clause (pinned in
    // custody_retention's own test); v134 (the source-lease expand) restores
    // the v86 text (pinned in source_leases' own test); nothing after it
    // redefines it.
    assert_eq!(
        creators.len(),
        5,
        "another migration redefines the maintenance trigger"
    );
    assert!(std::ptr::eq(
        super::sqlite::MIGRATIONS[creators[2]],
        migration
    ));
    assert!(std::ptr::eq(
        super::sqlite::MIGRATIONS[creators[3]],
        super::custody_retention::SCHEMA
    ));
    assert!(std::ptr::eq(
        super::sqlite::MIGRATIONS[creators[4]],
        super::source_leases::EXPAND
    ));
}

/// Internal terminal receipts compact under waiter pressure, oldest first;
/// user-scoped receipts, identity-retaining receipts and receipts of jobs
/// that are still active keep their full window.
#[tokio::test]
async fn waiter_pressure_compacts_internal_receipts_and_spares_protected_ones() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("waiters.db");
    let store = SqliteStore::open(&path).expect("store");
    let template = enqueue(1_000);
    store.enqueue_job(template.clone()).await.expect("template");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    let transaction = connection.unchecked_transaction().expect("transaction");
    // One active job whose old cancelled receipt must survive, plus one
    // terminal job carrying every other receipt.
    transaction
        .execute(
            "INSERT INTO background_jobs (id, kind, payload_version, payload_json, dedupe_key, priority,
            state, fence, revision, not_before_ms, created_at_ms, updated_at_ms)
        SELECT 'terminal', kind, payload_version, payload_json, 'terminal', priority,
            'succeeded', 1, 2, 1000, 1000, 1000 FROM background_jobs WHERE id=?1",
            [&template.id],
        )
        .expect("terminal job");
    let seed = |scope: &str,
                prefix: &str,
                job: &str,
                state: &str,
                retain: i64,
                n: i64,
                base: i64| {
        transaction
            .execute(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
            INSERT INTO background_job_waiters
            (request_scope, request_id, request_digest, job_id, consumer_kind, consumer_ref, priority,
             state, retain_identity, receipt_expires_ms, created_at_ms, updated_at_ms)
            SELECT ?2, ?3||printf('%05d', i), ?4, ?5, 'analysis', ?3||i, 1, ?6, ?7,
                ?8 + i + 604800000, ?8 + i, ?8 + i FROM n",
                rusqlite::params![n, scope, prefix, "b".repeat(64), job, state, retain, base],
            )
            .expect("receipts");
    };
    // Oldest of all: 8 user receipts, 8 identity-retaining receipts and 8
    // receipts of the still-active template job — all protected.
    seed("user:7", "user-", "terminal", "succeeded", 0, 8, 0);
    seed("analysis", "keep-", "terminal", "succeeded", 1, 8, 100);
    seed("subtitle", "live-", &template.id, "cancelled", 0, 8, 200);
    // Then enough internal terminal receipts to reach the cap exactly.
    let internal = MAX_WAITERS as i64 - 1 - 24;
    seed(
        "semantic",
        "done-",
        "terminal",
        "succeeded",
        0,
        internal,
        1_000,
    );
    transaction.commit().expect("commit fixture");
    let count = |sql: &str| {
        connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("count")
    };
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters"),
        MAX_WAITERS as i64
    );

    let mut fresh = enqueue(5_000);
    fresh.dedupe_key = "fragment:2".to_owned();
    assert!(matches!(
        store.enqueue_job(fresh.clone()).await.expect("closed"),
        EnqueueOutcome::QueueFull
    ));
    assert!(store.maintain_jobs(5_001).await.expect("pressure upkeep"));
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters"),
        MAX_WAITERS as i64 - MAX_PAGE_SIZE as i64,
        "one bounded page"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters WHERE request_scope = 'user:7'"),
        8
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters WHERE request_id LIKE 'keep-%'"),
        8
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters WHERE request_id LIKE 'live-%'"),
        8
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM background_job_waiters WHERE request_id LIKE 'done-%' AND request_id <= 'done-00128'"),
        0,
        "the oldest internal receipts went first"
    );
    fresh.now_ms = 5_002;
    fresh.not_before_ms = 5_002;
    assert!(matches!(
        store.enqueue_job(fresh).await.expect("reopened"),
        EnqueueOutcome::Accepted { .. }
    ));
    let mut remaining = count("SELECT COUNT(*) FROM background_job_waiters");
    let mut ticks = 0;
    while remaining >= WAITERS_PRESSURE as i64 {
        assert!(store.maintain_jobs(5_010 + ticks).await.expect("paging"));
        let next = count("SELECT COUNT(*) FROM background_job_waiters");
        assert!(next < remaining);
        remaining = next;
        ticks += 1;
        assert!(ticks < 16, "pressure paging must converge");
    }
    assert!(!store.maintain_jobs(5_100).await.expect("settled"));
}

#[tokio::test]
async fn background_job_yield_reason_survives_reclaim_without_charging_failure() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = enqueue(1_000);
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let job = claimed(&store, claim(&request.id, 0, 1_000)).await;
    let token = job.token.expect("token");
    for code in ["bad reason".to_owned(), "x".repeat(65)] {
        assert!(store
            .settle_job(SettleJob {
                token: token.clone(),
                settlement: JobSettlement::Yield {
                    error_code: Some(code),
                    checkpoint: None,
                    not_before_ms: 2_000
                },
                now_ms: 2_000,
            })
            .await
            .is_err());
    }
    assert!(store
        .settle_job(SettleJob {
            token,
            settlement: JobSettlement::Yield {
                error_code: Some("foreground_demand".into()),
                checkpoint: None,
                not_before_ms: 2_000
            },
            now_ms: 2_000,
        })
        .await
        .expect("yield"));
    let yielded = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(yielded.state, JobState::Queued);
    assert_eq!(yielded.yield_count, 0); // Counts compacted attempts only.
    assert_eq!(yielded.failed_attempts, 0);
    assert_eq!(
        yielded.last_error_code.as_deref(),
        Some("foreground_demand")
    );
    let reclaimed = claimed(&store, claim(&request.id, yielded.revision, 2_001)).await;
    assert_eq!(reclaimed.failed_attempts, 0);
    let attempts = store.job_attempts(&request.id).await.expect("attempts");
    let previous = attempts
        .iter()
        .find(|attempt| attempt.outcome.as_deref() == Some("yielded"))
        .expect("previous attempt");
    assert_eq!(previous.error_code.as_deref(), Some("foreground_demand"));
    assert!(store
        .settle_job(SettleJob {
            token: reclaimed.token.expect("second token"),
            settlement: JobSettlement::Yield {
                error_code: Some("production_deadline".into()),
                checkpoint: None,
                not_before_ms: 2_500
            },
            now_ms: 2_500,
        })
        .await
        .expect("deadline yield"));
    let deadline_job = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(deadline_job.failed_attempts, 0);
    let attempts = store.job_attempts(&request.id).await.expect("history");
    assert!(attempts
        .iter()
        .any(|a| a.error_code.as_deref() == Some("foreground_demand")));
    assert!(attempts
        .iter()
        .any(|a| a.error_code.as_deref() == Some("production_deadline")));
    let reclaimed = claimed(&store, claim(&request.id, deadline_job.revision, 2_501)).await;
    let legacy: JobSettlement =
        serde_json::from_str(r#"{"disposition":"yield","checkpoint":null,"not_before_ms":3000}"#)
            .expect("old worker wire format");
    assert!(store
        .settle_job(SettleJob {
            token: reclaimed.token.expect("token"),
            settlement: legacy,
            now_ms: 3_000
        })
        .await
        .expect("legacy yield"));
    let latest = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(latest.yield_count, 0);
    assert_eq!(
        store
            .job_attempts(&request.id)
            .await
            .expect("attempts")
            .iter()
            .filter(|attempt| attempt.outcome.as_deref() == Some("yielded"))
            .count(),
        3
    );
    assert_eq!(latest.failed_attempts, 0);
    assert_eq!(latest.last_error_code, None);
}

#[tokio::test]
async fn preparation_history_uses_source_identity_parent_metadata_and_published_copies() {
    use super::{LibraryStore, MediaStore};
    use crate::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let dir = tempfile::tempdir().expect("fixture");
    let path = dir.path().join("preparation.db");
    let store = SqliteStore::open(&path).expect("store");
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("preparation fixture");
    let item = |kind, parent| NewItem {
        library_id: library.id,
        kind,
        parent_id: parent,
        title: "Example".into(),
        year: None,
        season_number: Some(1),
        episode_number: Some(1),
    };
    let show = store
        .insert_item(&item(ItemKind::Show, None))
        .await
        .expect("preparation fixture");
    let season = store
        .insert_item(&item(ItemKind::Season, Some(show)))
        .await
        .expect("preparation fixture");
    let episode = store
        .insert_item(&item(ItemKind::Episode, Some(season)))
        .await
        .expect("preparation fixture");
    let file = store
        .upsert_file(
            episode,
            "/media/episode.mkv",
            100,
            1,
            &ProbeResult::default(),
        )
        .await
        .expect("preparation fixture");
    let conn = rusqlite::Connection::open(&path).expect("preparation fixture");
    conn.execute("UPDATE items SET metadata_at=123 WHERE id=?1", [show])
        .expect("preparation fixture");
    conn.execute("INSERT INTO background_transcode_artifacts(recipe_hash,manifest_digest,file_id,source_size,source_mtime,recipe_version,built_by_node_id,built_at_ms) VALUES ('recipe','manifest',?1,100,1,1,'node-a',1)",[file]).expect("preparation fixture");
    // A published manifest alone is not proof of any complete copy.
    let first = store
        .media_preparation_history(file)
        .await
        .expect("preparation fixture");
    assert_eq!(first["metadata_at"], 123);
    assert_eq!(first["copies"], 0);
    assert_eq!(first["analysis"], serde_json::json!([]));
    conn.execute("INSERT INTO transcode_cache_recipes(recipe_hash,file_id,recipe_version,created_at) VALUES ('recipe',?1,1,1)",[file]).expect("preparation fixture");
    conn.execute("INSERT INTO transcode_cache_locations(recipe_hash,node_id,storage_class,relative_dir,bytes,complete,manifest_digest,last_used_at,last_seen_at,storage_id,generation_id) VALUES ('recipe','node-a','local','copy',100,1,'manifest',1,1,'node:node-a:cache','copy')",[]).expect("preparation fixture");
    assert_eq!(
        store
            .media_preparation_history(file)
            .await
            .expect("preparation fixture")["copies"],
        1
    );
    conn.execute(
        "UPDATE background_transcode_artifacts SET source_mtime=2",
        [],
    )
    .expect("preparation fixture");
    assert_eq!(
        store
            .media_preparation_history(file)
            .await
            .expect("preparation fixture")["copies"],
        0
    );
    let mut explain=conn.prepare("EXPLAIN QUERY PLAN SELECT state FROM background_jobs WHERE kind='transcode_prepare' AND json_extract(payload_json,'$.file_id')=?1 AND json_extract(payload_json,'$.source_size')=100 AND json_extract(payload_json,'$.source_mtime')=1 ORDER BY updated_at_ms DESC LIMIT 128").expect("preparation fixture");
    let plan = explain
        .query_map([file], |r| r.get::<_, String>(3))
        .expect("preparation fixture")
        .collect::<Result<Vec<_>, _>>()
        .expect("preparation fixture")
        .join("\n");
    assert!(plan.contains("background_jobs_file_source"), "{plan}");
    assert!(!plan.contains("SCAN background_jobs"), "{plan}");
}

#[tokio::test]
async fn artifact_job_source_registration_is_not_required_during_foreground_startup_but_lost_fence_stays_lost(
) {
    use super::background_jobs_resources::{BackgroundSourceOwner, BackgroundSourceRegistration};
    let store = SqliteStore::open_in_memory().expect("real migrated store");
    // Simulate an already-admitted global original reader. An artifact-only
    // job must neither depend on that source file nor acquire source credit.
    store.queue_sql("INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,projection_json,started_at_ms,renewed_at_ms,expires_at_ms) VALUES('active-original','playback','active-original',1,'node-a','{}','[\"source_io\"]','startup','{\"source_quiescent\":false}',1000,1000,30000) RETURNING CASE WHEN json_valid($1) THEN 'true' ELSE 'false' END AS result_json".into(),"{}".into(),true,true).await.expect("foreground pressure fixture");
    let mut request = enqueue(1000);
    request.payload = JobPayload::ArtifactHydrate {
        artifact_key: format!("fragment:{}", "a".repeat(64)),
        target_node_id: "node-a".into(),
    };
    let id = request.id.clone();
    store
        .enqueue_job(request)
        .await
        .expect("real artifact work");
    let mut attempt = claim(&id, 0, 1001);
    attempt.kind = JobKind::ArtifactHydrate;
    let job = claimed(&store, attempt).await;
    let token = job.token.expect("exact live artifact claim");
    assert!(matches!(
        store
            .register_background_source_custody(
                BackgroundSourceOwner::Job {
                    token: token.clone()
                },
                1002
            )
            .await
            .expect("no original input"),
        BackgroundSourceRegistration::NotRequired
    ));
    assert!(!store
        .source_io_holders(1002)
        .await
        .expect("source holder projection")
        .iter()
        .any(|holder| holder.work_id == id));
    let mut wrong = token;
    wrong.fence += 1;
    assert!(matches!(
        store
            .register_background_source_custody(BackgroundSourceOwner::Job { token: wrong }, 1003)
            .await
            .expect("invalid owner remains distinct"),
        BackgroundSourceRegistration::LostOwnership
    ));
}

#[tokio::test]
async fn advertised_manual_scan_wins_cross_type_claim_and_expiry_releases_the_turn() {
    use super::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use super::LibraryStore;
    use crate::domain::{LibraryKind, NewLibrary};
    let store = SqliteStore::open_in_memory().expect("store");
    // One maintenance reader for the library root plus the spare live slot.
    super::SettingsStore::put_setting(&store, super::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
        .await
        .expect("source readers per root");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/movies".into()],
            anime: false,
        })
        .await
        .expect("library");
    let enqueue_scan = |trigger| NewLibraryWork {
        request_id: uuid::Uuid::new_v4().to_string(),
        library_id: library.id,
        input: LibraryWorkInput::Full {
            refresh: false,
            trigger,
        },
        now_ms: 1000,
    };
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_library_work(enqueue_scan(LibraryTrigger::Scheduled))
        .await
        .expect("scheduled scan")
    else {
        panic!("not admitted")
    };
    assert!(!store
        .advertise_library_turn(
            &job_id,
            0,
            "node-a",
            &library.paths,
            LibraryTurnCapacity::Available,
            1001
        )
        .await
        .expect("scheduled intent"));
    store
        .enqueue_library_work(enqueue_scan(LibraryTrigger::Manual))
        .await
        .expect("manual joined scheduled");
    let page = store
        .list_jobs(JobQuery {
            node_id: None,
            state: None,
            kind: None,
            after_id: None,
            limit: 16,
        })
        .await
        .expect("page");
    let revision = page
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .expect("joined scan is queued")
        .revision;
    let ordinary = enqueue(1000);
    store.enqueue_job(ordinary.clone()).await.expect("fragment");
    assert!(!store
        .advertise_library_turn(
            &job_id,
            revision,
            "node-a",
            &["/old-root".into()],
            LibraryTurnCapacity::Available,
            1001
        )
        .await
        .expect("changed roots"));
    assert!(store
        .advertise_library_turn(
            &job_id,
            revision,
            "node-a",
            &library.paths,
            LibraryTurnCapacity::Available,
            1001
        )
        .await
        .expect("verified scan"));
    assert!(matches!(
        store
            .claim_job(claim(&ordinary.id, 0, 1002))
            .await
            .expect("racing fragment"),
        ClaimOutcome::Contended
    ));
    // A real playback consumer keeps the protected lane while the manual scan waits.
    let mut viewer = enqueue(1000);
    reads_other_bytes(&mut viewer, "e");
    viewer.dedupe_key = "viewer".into();
    viewer.request.scope = "playback-artifact".into();
    viewer.request.consumer_kind = "playback_fragment".into();
    viewer.request.target_node_id = Some("node-a".into());
    viewer.request.deadline_ms = Some(60_000);
    store.enqueue_job(viewer.clone()).await.expect("viewer");
    claimed(&store, claim(&viewer.id, 0, 1003)).await;
    // The reporting voter vanished. Its expired signal cannot idle the free ordinary slot.
    let fragment = claimed(&store, claim(&ordinary.id, 0, 8001)).await;
    assert!(store
        .advertise_library_turn(
            &job_id,
            revision,
            "node-b",
            &library.paths,
            LibraryTurnCapacity::Available,
            8002
        )
        .await
        .expect("live peer"));
    let mut manual = claim(&job_id, revision, 8003);
    manual.kind = JobKind::LibraryScan;
    assert!(matches!(
        store
            .claim_job(manual.clone())
            .await
            .expect("preserve live reader"),
        ClaimOutcome::Contended
    ));
    store
        .settle_job(SettleJob {
            token: fragment.token.expect("owner"),
            settlement: JobSettlement::Yield {
                error_code: None,
                checkpoint: None,
                not_before_ms: 8004,
            },
            now_ms: 8004,
        })
        .await
        .expect("safe boundary");
    let next = store
        .list_jobs(JobQuery {
            node_id: None,
            state: None,
            kind: Some(JobKind::FragmentIndexBuild),
            after_id: None,
            limit: 16,
        })
        .await
        .expect("next");
    let retry = next
        .jobs
        .iter()
        .find(|j| j.id == ordinary.id)
        .expect("yielded fragment is queued");
    assert!(matches!(
        store
            .claim_job(claim(&ordinary.id, retry.revision, 8005))
            .await
            .expect("racing retry"),
        ClaimOutcome::Contended
    ));
    manual.node_id = "node-b".into();
    manual.now_ms = 8005;
    manual.dispatched_at_ms = 8005;
    claimed(&store, manual).await;
}

#[tokio::test]
async fn busy_scan_voter_keeps_its_local_turn_without_blocking_a_free_remote_disk(
) -> Result<(), Box<dyn std::error::Error>> {
    use super::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use super::background_jobs_resources::{StorageDomainApply, StorageDomainMapping};
    use super::LibraryStore;
    use crate::domain::{LibraryKind, NewLibrary};

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("busy-voter.sqlite");
    let store = SqliteStore::open(&path)?;
    let observed = rusqlite::Connection::open(&path)?;
    let mut libraries = Vec::new();
    for name in ["a", "b"] {
        libraries.push(
            store
                .create_library(&NewLibrary {
                    name: name.into(),
                    kind: LibraryKind::Movies,
                    paths: vec![format!("/{name}").into()],
                    anime: false,
                })
                .await?,
        );
    }
    let a = &libraries[0];
    let b = &libraries[1];
    let mappings = libraries
        .iter()
        .map(|l| StorageDomainMapping {
            library_id: l.id,
            root_path: l.paths[0].display().to_string(),
            domain_id: l.name.clone(),
        })
        .collect();
    store
        .save_storage_domains(mappings, None, 900)
        .await?
        .expect("valid roots");
    assert!(matches!(
        store.apply_pending_storage_domains(900).await?,
        StorageDomainApply::Applied { .. }
    ));
    let enqueue_library = |library_id, trigger| NewLibraryWork {
        library_id,
        request_id: uuid::Uuid::new_v4().to_string(),
        now_ms: 1000,
        input: LibraryWorkInput::Full {
            refresh: false,
            trigger,
        },
    };
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_library_work(enqueue_library(a.id, LibraryTrigger::Manual))
        .await?
    else {
        panic!("manual scan")
    };
    let advertise =
        |capacity, now| store.advertise_library_turn(&job_id, 0, "node-a", &a.paths, capacity, now);
    let expiry = || {
        observed.query_row(
            "SELECT expires_at_ms FROM dispatch_turn_ready WHERE job_id=?1 AND node_id='node-a'",
            [&job_id],
            |r| r.get::<_, i64>(0),
        )
    };
    let yield_grant = |token, now_ms| {
        store.settle_job(SettleJob {
            token,
            now_ms,
            settlement: JobSettlement::Yield {
                error_code: None,
                checkpoint: None,
                not_before_ms: 100_000,
            },
        })
    };

    assert!(advertise(LibraryTurnCapacity::Available, 1000).await?);
    for now in [1001, 10001, 20001] {
        // An unrelated task owns the heavy lane on the only readable node.
        // Explicit manual intent remains true for priority on its local semaphore.
        assert!(advertise(LibraryTurnCapacity::HeavyOccupied, now).await?);
        assert_eq!(
            expiry()?,
            now,
            "withdraw an earlier positive observation immediately"
        );
        let mut remote = enqueue(now);
        remote.dedupe_key = format!("remote:{now}");
        store.enqueue_job(remote.clone()).await?;
        let mut attempt = claim(&remote.id, 0, now);
        attempt.node_id = "node-b".into();
        let job = claimed(&store, attempt).await;
        assert!(advertise(LibraryTurnCapacity::HeavyOccupied, now + 1).await?);
        assert_eq!(
            expiry()?,
            now + 1,
            "another node's source lease cannot justify a handoff"
        );
        assert!(yield_grant(job.token.expect("running job token"), now + 2).await?);
    }

    let EnqueueOutcome::Accepted { job_id: other, .. } = store
        .enqueue_library_work(enqueue_library(b.id, LibraryTrigger::Scheduled))
        .await?
    else {
        panic!("other disk")
    };
    let mut attempt = claim(&other, 0, 30000);
    attempt.kind = JobKind::LibraryScan;
    let other = claimed(&store, attempt).await;
    assert!(advertise(LibraryTurnCapacity::HeavyOccupied, 30001).await?);
    assert_eq!(expiry()?, 30001, "same node but disjoint source");
    assert!(yield_grant(other.token.expect("running job token"), 30002).await?);

    let mut holder = enqueue(40000);
    holder.dedupe_key = "turning-over".into();
    store.enqueue_job(holder.clone()).await?;
    let holder = claimed(&store, claim(&holder.id, 0, 40000)).await;
    assert!(advertise(LibraryTurnCapacity::HeavyOccupied, 40001).await?);
    assert_eq!(
        expiry()?,
        44001,
        "exact live local fence on an overlapping source gives one short handoff"
    );
    assert!(yield_grant(holder.token.expect("running job token"), 40002).await?);
    let mut contender = enqueue(40003);
    contender.dedupe_key = "racing-release".into();
    store.enqueue_job(contender.clone()).await?;
    let mut remote = claim(&contender.id, 0, 40003);
    remote.node_id = "node-b".into();
    assert!(matches!(
        store.claim_job(remote).await?,
        ClaimOutcome::Contended
    ));
    let mut local = claim(&job_id, 0, 40004);
    local.kind = JobKind::LibraryScan;
    claimed(&store, local).await;
    Ok(())
}

#[tokio::test]
async fn a_viewer_waiting_on_its_titles_measurement_reads_beside_background_work() {
    // 2026-11-12: Twilight's FEL measurement sat queued for five days behind
    // library and subtitle work, because only playback demand may read
    // alongside the one background source reader and a viewer waiting on a
    // measurement was not counted as playback demand.
    let store = SqliteStore::open_in_memory().expect("store");
    // This unrooted fixture uses one maintenance reader under the generic
    // source_io fallback, plus the spare slot for live demand.
    super::SettingsStore::put_setting(&store, super::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
        .await
        .expect("source readers per root");
    let job = |index: usize, viewer: Option<i64>| {
        let mut request = enqueue(1_000);
        request.dedupe_key = format!("fragment:{index}");
        if let Some(deadline) = viewer {
            request.request.scope = "playback-qualification".to_owned();
            request.request.consumer_kind = "playback_qualification".to_owned();
            request.request.deadline_ms = Some(deadline);
        }
        request
    };
    let background = job(0, None);
    store
        .enqueue_job(background.clone())
        .await
        .expect("background");
    claimed(&store, claim(&background.id, 0, 1_000)).await;
    let ordinary = job(1, None);
    let lapsed = job(2, Some(1_001));
    let watching = job(3, Some(60_000));
    for request in [&ordinary, &lapsed, &watching] {
        store.enqueue_job(request.clone()).await.expect("enqueue");
    }
    for request in [&ordinary, &lapsed] {
        assert!(matches!(
            store
                .claim_job(claim(&request.id, 0, 1_002))
                .await
                .expect("claim"),
            ClaimOutcome::Contended
        ));
    }
    claimed(&store, claim(&watching.id, 0, 1_002)).await;
}

#[tokio::test]
async fn a_waiting_viewer_attaches_and_renews_its_demand_on_the_title_scan() {
    use crate::{
        domain::{DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult},
        store::{dv_title_jobs::TitleViewerRequest, LibraryStore, MediaStore},
        transcode::{
            dv_fel_qualification as q, EnhancementRateEnvelope, EnhancementRateLimits,
            EnhancementRateProvenance,
        },
    };
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("jobs.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(path).expect("fixture connection");
    let library = store
        .create_library(&NewLibrary {
            name: "viewer-title".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "viewer title".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file = store
        .upsert_file(
            item,
            "/media/viewer-title.mkv",
            100,
            1,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    rpu_present: Some(true),
                    el_present: Some(true),
                    ..Default::default()
                },
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("source");
    let envelope = EnhancementRateEnvelope::resolve(
        90_000,
        EnhancementRateProvenance::ContainerAverageVideoUpperBound,
        3840,
        2160,
        (24, 1),
        true,
        EnhancementRateLimits::default(),
    )
    .expect("envelope");
    let recipe = q::FelRecipeRequest::new(
        "b".repeat(64),
        100,
        1,
        envelope,
        q::FelRecipeOutput::new(0, (3840, 2160), (24, 1)),
    );
    let viewer = |deadline, now| TitleViewerRequest {
        file_id: file,
        viewer: "viewer-1".into(),
        request: recipe.clone(),
        scanner_digest: "a".repeat(64),
        scanner_generation: 1,
        deadline_ms: deadline,
        now_ms: now,
    };
    assert!(!store
        .attach_dv_title_viewer(viewer(60_000, 1_000))
        .await
        .expect("unregistered recipe"));
    assert!(store
        .request_dv_fel_variant(file, &recipe)
        .await
        .expect("registered request"));
    db.execute("UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_fel_requests_v3.'||?1||'.source_size',99) WHERE id=?2",
        rusqlite::params![recipe.identity,file]).expect("old source request fixture");
    assert!(!store
        .attach_dv_title_viewer(viewer(60_000, 1_000))
        .await
        .expect("old source cannot bootstrap"));
    assert!(store
        .request_dv_fel_variant(file, &recipe)
        .await
        .expect("restore registered current source"));
    db.execute(
        "UPDATE dv_title_jobs_demand SET terminal=1 WHERE file_id=?1",
        [file],
    )
    .expect("terminal fixture");
    assert!(store
        .dv_title_playback_demands(0, 1_000, None)
        .await
        .expect("no live viewers")
        .is_empty());
    let terminal: i64 = db
        .query_row(
            "SELECT terminal FROM dv_title_jobs_demand WHERE file_id=?1",
            [file],
            |r| r.get(0),
        )
        .expect("unchanged terminal");
    assert_eq!(terminal, 1, "read-only live discovery never reopens demand");
    // The recipe can be measured, and so stop being wanted, after an attach
    // has read the title and before it writes. The scan and the waiter that
    // justifies it are one commit: neither may land without the other.
    struct MeasuredAfterRead<'a> {
        store: &'a SqliteStore,
        db: &'a std::sync::Mutex<rusqlite::Connection>,
        calls: std::sync::atomic::AtomicUsize,
        file: i64,
        identity: &'a str,
    }
    #[async_trait::async_trait]
    impl QueueSql for MeasuredAfterRead<'_> {
        async fn queue_transaction(
            &self,
            statements: Vec<(String, String)>,
        ) -> Result<(), crate::error::StoreError> {
            self.store.queue_transaction(statements).await
        }
        async fn queue_sql(
            &self,
            sql: String,
            request: String,
            mutation: bool,
            authoritative: bool,
        ) -> Result<Vec<String>, crate::error::StoreError> {
            let rows = self
                .store
                .queue_sql(sql, request, mutation, authoritative)
                .await?;
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                assert_eq!(rows.len(), 1, "the title was attachable when read");
                self.db.lock().expect("fixture").execute(
                    "UPDATE files SET probe_json=json_remove(probe_json,'$.plurx_dv_fel_requests_v3.'||?1) WHERE id=?2",
                    rusqlite::params![self.identity, self.file],
                ).expect("recipe measured");
            }
            Ok(rows)
        }
    }
    let race_db = std::sync::Mutex::new(
        rusqlite::Connection::open(dir.path().join("jobs.db")).expect("race connection"),
    );
    let racing = MeasuredAfterRead {
        store: &store,
        db: &race_db,
        calls: std::sync::atomic::AtomicUsize::new(0),
        file,
        identity: &recipe.identity,
    };
    assert!(
        !super::dv_title_jobs::attach_viewer(&racing, viewer(60_000, 1_000))
            .await
            .expect("the recipe is no longer wanted")
    );
    let left: (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM background_jobs WHERE kind='dv_title_scan'),
              (SELECT count(*) FROM background_job_waiters)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("nothing admitted");
    assert_eq!(left, (0, 0), "no scan is queued without its viewer");
    assert!(store
        .request_dv_fel_variant(file, &recipe)
        .await
        .expect("recipe wanted again"));
    // Draining declines new background work, never a waiting viewer: the
    // viewer's attach queues the title scan even while dv work drains.
    let scans: i64 = db
        .query_row(
            "SELECT count(*) FROM background_jobs WHERE kind='dv_title_scan'",
            [],
            |r| r.get(0),
        )
        .expect("scan count");
    assert_eq!(scans, 0, "the viewer's attach is what queues the scan");
    db.execute(
        "INSERT INTO settings(key,value) VALUES('jobs.draining.dv','true')",
        [],
    )
    .expect("dv drains");
    assert!(store
        .attach_dv_title_viewer(viewer(60_000, 1_000))
        .await
        .expect("bootstrap"));
    let live = store
        .dv_title_playback_demands(0, 1_001, None)
        .await
        .expect("live");
    let job = live[0].queued_job_id.clone().expect("queued job");
    db.execute("UPDATE background_job_waiters SET consumer_ref='legacy-viewer' WHERE consumer_kind='playback_qualification'",[]).expect("legacy demand fixture");
    assert!(store
        .attach_dv_title_viewer(viewer(90_000, 30_000))
        .await
        .expect("renew legacy waiter"));
    let (count,deadline,reference):(i64,i64,String)=db.query_row(
        "SELECT count(*),max(deadline_ms),max(consumer_ref) FROM background_job_waiters WHERE job_id=?1 AND consumer_kind='playback_qualification' AND state='pending'",
        [&job],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).expect("viewer waiter");
    assert_eq!(
        (count, deadline, reference),
        (1, 90_000, recipe.identity.clone())
    );
    db.execute("UPDATE background_job_waiters SET state='cancelled' WHERE consumer_kind='playback_qualification'",[]).expect("lapsed demand");
    assert!(store
        .attach_dv_title_viewer(viewer(200_000, 110_000))
        .await
        .expect("explicit viewer renewal"));
    assert!(store
        .attach_dv_title_viewer(viewer(1_000, 2_000))
        .await
        .is_err());
    // A worker can consume the exact request after registration commits but
    // before its caller's authoritative observation. That is success too.
    struct ConsumeBeforeRead<'a> {
        store: &'a SqliteStore,
        file: i64,
        receipt: serde_json::Value,
    }
    #[async_trait::async_trait]
    impl QueueSql for ConsumeBeforeRead<'_> {
        async fn queue_transaction(
            &self,
            statements: Vec<(String, String)>,
        ) -> Result<(), crate::error::StoreError> {
            self.store.queue_transaction(statements).await?;
            assert!(
                self.store
                    .put_dv_fel_verdict(self.file, 100, 1, &self.receipt)
                    .await?
            );
            Ok(())
        }
        async fn queue_sql(
            &self,
            sql: String,
            request: String,
            mutation: bool,
            authoritative: bool,
        ) -> Result<Vec<String>, crate::error::StoreError> {
            self.store
                .queue_sql(sql, request, mutation, authoritative)
                .await
        }
    }
    let receipt = q::FelRecipeVerdict {
        request: recipe.clone(),
        verdict: q::FelVerdict::unmeasurable(recipe.identity.clone(), 100, 1, 120_001),
        encoder: Some(q::EncoderClass {
            family: "Vaapi".into(),
            gpu: "0x1002:0x15bf".into(),
            driver: "Mesa 26.0".into(),
            ffmpeg: "FFmpeg 8.0".into(),
        }),
    };
    let racing = ConsumeBeforeRead {
        store: &store,
        file,
        receipt: serde_json::to_value(receipt).expect("receipt"),
    };
    assert!(
        super::dv_title_jobs::request_fel_variant(&racing, file, &recipe)
            .await
            .expect("worker finished before observation")
    );
}

/// Retirement keeps only v4 FEL state on Profile 7 FEL titles: requests below
/// recipe v4, verdict rows with no encoder class, the v1 verdict and any
/// entry that is not a JSON object go, and only a title that held a verdict
/// keeps a variants object. A title whose complete scan rules out a full
/// layer (MEL, or RPUs that disagree) loses every FEL key:
/// its requests could never be measured and held its title scan back
/// forever. Other titles are never rewritten.
#[tokio::test]
async fn retiring_pre_v4_fel_state_keeps_only_v4_entries_on_fel_titles() {
    use crate::{
        domain::{DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult},
        store::{LibraryStore, MediaStore},
    };
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("jobs.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(path).expect("fixture connection");
    let library = store
        .create_library(&NewLibrary {
            name: "pre-v4".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("library");
    let mut files = Vec::new();
    for (name, profile) in [
        ("requests", 7),
        ("verdicts", 7),
        ("clean", 7),
        ("profile8", 8),
        ("mel", 7),
        ("inconsistent-kind", 7),
        ("unknown-kind", 7),
        ("fel-scanned", 7),
        ("mel-clean", 7),
        ("malformed-kind", 7),
    ] {
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: name.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file = store
            .upsert_file(
                item,
                &format!("/media/{name}.mkv"),
                100,
                1,
                &ProbeResult {
                    video_codec: Some("hevc".into()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(profile),
                        rpu_present: Some(true),
                        el_present: Some(true),
                        ..Default::default()
                    },
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("source");
        files.push(file);
    }
    let documents = [
        r#"{"plurx_dv_fel_requests_v3":{"old":{"recipe_version":0},"new":{"recipe_version":4},"junk":"x"}}"#,
        r#"{"plurx_dv_fel_v1":{"admitted":true},"plurx_dv_fel_variants_v3":{"pre":{"request":{}},"v4":{"encoder":{}},"junk":"y"}}"#,
        r#"{"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}},"plurx_dv_fel_requests_v3":{"new":{"recipe_version":4}}}"#,
        r#"{"plurx_dv_fel_v1":{"admitted":true}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"consistent","value":"mel"}},"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}},"plurx_dv_fel_requests_v3":{"new":{"recipe_version":4}},"plurx_dv_fel_v1":{"admitted":false},"other":1}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"inconsistent"}},"plurx_dv_fel_requests_v3":{"new":{"recipe_version":4}}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"unknown"}},"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"consistent","value":"fel"}},"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}},"plurx_dv_fel_requests_v3":{"new":{"recipe_version":4}}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"consistent","value":"mel"}}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"consistent"}},"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}}}"#,
    ];
    for (file, document) in files.iter().zip(documents) {
        db.execute(
            "UPDATE files SET probe_json=?1 WHERE id=?2",
            rusqlite::params![document, file],
        )
        .expect("probe fixture");
    }
    assert!(store.retire_obsolete_dv_fel(0).await.is_err());
    assert_eq!(store.retire_obsolete_dv_fel(8).await.expect("retire"), 4);
    assert_eq!(store.retire_obsolete_dv_fel(8).await.expect("drained"), 0);
    let document = |file: i64| -> serde_json::Value {
        let text: String = db
            .query_row("SELECT probe_json FROM files WHERE id=?1", [file], |row| {
                row.get(0)
            })
            .expect("probe");
        serde_json::from_str(&text).expect("json")
    };
    assert_eq!(
        document(files[9]),
        serde_json::from_str::<serde_json::Value>(documents[9]).expect("malformed scan fixture"),
        "a malformed layer record keeps current FEL qualification data"
    );
    assert_eq!(
        document(files[0]),
        serde_json::json!({"plurx_dv_fel_requests_v3":{"new":{"recipe_version":4}}}),
        "a title with only requests gains no once-qualified mark"
    );
    assert_eq!(
        document(files[1]),
        serde_json::json!({"plurx_dv_fel_variants_v3":{"v4":{"encoder":{}}}})
    );
    assert_eq!(
        document(files[4]),
        serde_json::json!({"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"consistent","value":"mel"}},"other":1}),
        "a MEL title keeps no FEL key, not even a once-qualified mark"
    );
    assert_eq!(
        document(files[5]),
        serde_json::json!({"plurx_dv_title_v1":{"complete":1,"el_kind":{"state":"inconsistent"}}})
    );
    for (file, original) in [
        (files[2], documents[2]),
        (files[3], documents[3]),
        (files[6], documents[6]),
        (files[7], documents[7]),
        (files[8], documents[8]),
    ] {
        assert_eq!(
            document(file),
            serde_json::from_str::<serde_json::Value>(original).expect("original")
        );
    }
}

/// The SQL rule the FEL sweeps use agrees with the Rust one for every form of
/// the title scan's record, and is never NULL: `NOT` of a NULL dropped every
/// FEL title scanned before `el_kind` existed from re-qualification.
#[test]
fn the_sql_fel_rule_out_matches_the_rust_rule_for_every_record() {
    let db = rusqlite::Connection::open_in_memory().expect("database");
    let rule = super::dv_title_jobs::TITLE_SCAN_RULES_OUT_FEL;
    for document in [
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"consistent","value":"fel"}}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"consistent","value":"mel"}}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"inconsistent"}}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"unknown"}}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":"garbage"}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"consistent"}}}"#,
        r#"{"plurx_dv_title_v1":{"el_kind":{"state":"consistent","value":"bogus"}}}"#,
        r#"{"plurx_dv_title_v1":{"complete":1}}"#,
        r#"{}"#,
    ] {
        let sql: Option<i64> = db
            .query_row(
                &format!("SELECT {rule} FROM (SELECT ?1 AS probe_json) f"),
                [document],
                |row| row.get(0),
            )
            .expect("rule");
        let rust = crate::scan::dv_title::title_scan_rules_out_fel(document);
        assert_eq!(sql, Some(i64::from(rust)), "{document}");
    }
}

/// The overview and the job lists look for each failure's later runs on every
/// poll. Each step has to start from the failure: starting from the retained
/// analysis receipts reads thousands of them, and every index build for each.
#[test]
fn later_runs_of_an_index_build_are_sought_from_the_failure() {
    use super::background_jobs_observation::{causes_sql, job_list_sql, latest_run_sql};
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("later-runs.db");
    let _store = SqliteStore::open(&path).expect("migrated store");
    let conn = rusqlite::Connection::open(&path).expect("reader");
    for (name, sql) in [
        ("causes", causes_sql()),
        ("latest run", latest_run_sql()),
        ("list", job_list_sql(Some(JobListState::Failed), "0", true)),
    ] {
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .query_map(["{}"], |row| row.get::<_, String>(3))
            .expect("plan")
            .collect::<Result<Vec<_>, _>>()
            .expect("plan rows");
        let steps = |table: &str| {
            plan.iter()
                .filter(|step| {
                    ["SEARCH", "SCAN"]
                        .iter()
                        .any(|verb| step.starts_with(&format!("{verb} {table} ")))
                })
                .collect::<Vec<_>>()
        };
        // Each index build is sought twice, by artifact and by the work a request
        // names, and each subtitle extraction once, from its own request.
        for (table, seek, count) in [
            ("request", "(component=? AND file_id=?", 3),
            ("linked", "(request_scope=? AND request_id=?)", 3),
            ("served", "(job_id=?)", 2),
            ("own", "(request_id=?)", 3),
        ] {
            let mut steps = steps(table);
            // The list names its library requests the same.
            steps.retain(|step| !step.contains("background_library_requests"));
            assert_eq!(steps.len(), count, "{name}: {table}: {plan:#?}");
            assert!(
                steps.iter().all(|step| step.contains(seek)),
                "{name}: {table} is not sought from the failure: {plan:#?}"
            );
        }
        assert!(
            steps("run").iter().any(|step| step.contains("(id=?)")),
            "{name}: {plan:#?}"
        );
    }
}

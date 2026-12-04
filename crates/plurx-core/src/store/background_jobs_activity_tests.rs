//! The Activity page's queue reads and administrator controls: pace, churn
//! and causes from known attempts (AC-6), front-of-queue ordering, node
//! pinning and group pause.

use super::background_jobs::*;
use super::sqlite::SqliteStore;
use super::SettingsStore;

const MINUTE: i64 = 60_000;

fn fragment_job(now_ms: i64) -> EnqueueJob {
    let id = uuid::Uuid::new_v4().to_string();
    EnqueueJob {
        id: id.clone(),
        payload: JobPayload::FragmentIndexBuild {
            file_id: 1,
            source_generation: "source:1".to_owned(),
            source_size: 100,
            source_mtime: 1,
            source_sha256: "d".repeat(64),
            cache_key: "c".repeat(64),
            pipeline_digest: "a".repeat(64),
        },
        dedupe_key: id,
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

fn claim(job: &BackgroundJob, node: &str, now_ms: i64) -> ClaimJob {
    ClaimJob {
        job_id: job.id.clone(),
        expected_revision: job.revision,
        node_id: node.to_owned(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::FragmentIndexBuild,
        payload_version: 1,
        now_ms,
        dispatched_at_ms: now_ms,
    }
}

fn candidates(node: &str, now_ms: i64, after: Option<CandidateCursor>) -> CandidateQuery {
    CandidateQuery {
        node_id: node.to_owned(),
        kinds: vec![JobKind::FragmentIndexBuild],
        after,
        now_ms,
        limit: 10,
        admissible_only: false,
    }
}

async fn listed(store: &SqliteStore, node: &str, now_ms: i64) -> Vec<String> {
    store
        .job_candidates(candidates(node, now_ms, None))
        .await
        .expect("candidates")
        .jobs
        .into_iter()
        .map(|job| job.id)
        .collect()
}

/// AC-6: per-group pace and the churn count come from the job history with
/// the stated definitions (`KindAttemptWindow`, `GroupActivity`,
/// `JobChurn`), checked against known attempts.
#[tokio::test]
async fn overview_pace_churn_and_causes_follow_known_attempts() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("activity.db");
    let store = SqliteStore::open(&path).expect("store");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    let now = 100 * 24 * 60 * MINUTE;
    // (kind, node, outcome, finished, failed job code + updated time)
    type Attempt<'a> = (&'a str, &'a str, &'a str, i64, Option<(&'a str, i64)>);
    let attempts: [Attempt; 13] = [
        ("fragment_index_build", "a", "succeeded", now - MINUTE, None),
        (
            "fragment_index_build",
            "a",
            "succeeded",
            now - 14 * MINUTE,
            None,
        ),
        // Finished in the 30-minute window, outside the 15-minute pace.
        (
            "fragment_index_build",
            "b",
            "succeeded",
            now - 20 * MINUTE,
            None,
        ),
        // Outside every window.
        (
            "fragment_index_build",
            "a",
            "succeeded",
            now - 40 * MINUTE,
            None,
        ),
        ("fragment_index_build", "a", "retry", now - MINUTE, None),
        (
            "fragment_index_build",
            "a",
            "yielded",
            now - 4 * MINUTE,
            None,
        ),
        // Outside the five-minute churn window.
        (
            "fragment_index_build",
            "a",
            "yielded",
            now - 6 * MINUTE,
            None,
        ),
        (
            "fragment_index_build",
            "c",
            "lease_expired",
            now - 1_000,
            None,
        ),
        (
            "fragment_index_build",
            "b",
            "failed",
            now - 2 * MINUTE,
            Some(("boom", now - 2 * MINUTE)),
        ),
        // Failed 25 hours ago: no longer a cause.
        (
            "fragment_index_build",
            "b",
            "failed",
            now - 25 * 60 * MINUTE,
            Some(("boom", now - 25 * 60 * MINUTE)),
        ),
        ("library_scan", "c", "succeeded", now - 5 * MINUTE, None),
        ("library_scan", "c", "retry", now - 2 * MINUTE, None),
        (
            "library_scan",
            "c",
            "failed",
            now - 60 * MINUTE,
            Some(("root_gone", now - 60 * MINUTE)),
        ),
    ];
    for (kind, node, outcome, finished, failure) in attempts {
        let request = fragment_job(1);
        let id = request.id.clone();
        store.enqueue_job(request).await.expect("seed job");
        connection
            .execute(
                "INSERT INTO background_job_attempts
                (job_id, fence, claim_id, owner_node_id, owner_boot_id,
                 started_at_ms, resolve_until_ms, finished_at_ms, outcome)
                 VALUES (?1, 1, ?1, ?2, 'boot', ?3 - 30000, ?3, ?3, ?4)",
                rusqlite::params![id, node, finished, outcome],
            )
            .expect("seed attempt");
        connection
            .execute(
                "UPDATE background_jobs SET kind = ?2 WHERE id = ?1",
                rusqlite::params![id, kind],
            )
            .expect("seed kind");
        if let Some((code, updated)) = failure {
            connection
                .execute(
                    "UPDATE background_jobs SET state = 'failed', last_error_code = ?2,
                     updated_at_ms = ?3 WHERE id = ?1",
                    rusqlite::params![id, code, updated],
                )
                .expect("seed failure");
        }
    }
    let observation = store.job_overview(now).await.expect("overview");
    let fragment = observation
        .attempts
        .iter()
        .find(|row| row.kind == "fragment_index_build")
        .expect("fragment attempts");
    assert_eq!(
        (
            fragment.paced,
            fragment.retries,
            fragment.yields,
            fragment.lost_leases
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(
        (fragment.succeeded, fragment.failed, fragment.cancelled),
        (3, 1, 0)
    );
    assert_eq!(fragment.nodes, ["a", "b"]);
    assert_eq!(
        fragment
            .last
            .as_ref()
            .map(|last| (last.node_id.as_str(), last.finished_at_ms)),
        Some(("a", now - MINUTE))
    );

    let summary = summarize_activity(&observation);
    let group = |id: &str| {
        summary
            .groups
            .iter()
            .find(|group| group.id == id)
            .expect("group")
            .clone()
    };
    let analysis = group("analysis");
    assert_eq!(analysis.completed_window, 2);
    assert_eq!(analysis.pace_window_ms, 15 * MINUTE);
    assert!((analysis.pace_per_min - 2.0 / 15.0).abs() < 1e-9);
    assert_eq!(analysis.failed_24h, 1);
    let library = group("library");
    assert_eq!(library.completed_window, 1);
    assert_eq!(library.failed_24h, 1);
    assert_eq!(library.last_finished_ms, Some(now - 5 * MINUTE));
    assert_eq!(group("dv").pace_per_min, 0.0);
    assert_eq!(group("dv").eta_ms, None);
    assert_eq!(
        summary.churn,
        JobChurn {
            window_ms: 5 * MINUTE,
            retries: 2,
            yields: 1,
            lost_leases: 1,
        }
    );
    let boom = summary
        .causes
        .iter()
        .find(|cause| cause.code == "boom")
        .expect("boom cause");
    assert_eq!(
        (boom.group, boom.count, boom.retryable),
        ("analysis", 1, true)
    );
    assert_eq!(boom.nodes, ["b"]);
    let gone = summary
        .causes
        .iter()
        .find(|cause| cause.code == "root_gone")
        .expect("library cause");
    assert_eq!(
        (gone.group, gone.count, gone.retryable),
        ("library", 1, false)
    );
    assert_eq!(summary.causes.len(), 2);
}

/// Pace over a queue: the queued count at the group's pace.
#[tokio::test]
async fn overview_eta_is_queued_work_at_the_group_pace() {
    let store = SqliteStore::open_in_memory().expect("store");
    let now = 10 * 60 * MINUTE;
    for _ in 0..3 {
        store.enqueue_job(fragment_job(now)).await.expect("queued");
    }
    let mut observation = store.job_overview(now).await.expect("overview");
    observation.attempts.push(KindAttemptWindow {
        kind: "fragment_index_build".into(),
        paced: 6,
        retries: 0,
        yields: 0,
        lost_leases: 0,
        succeeded: 6,
        failed: 0,
        cancelled: 0,
        last: None,
        nodes: Vec::new(),
    });
    let summary = summarize_activity(&observation);
    let analysis = summary
        .groups
        .iter()
        .find(|group| group.id == "analysis")
        .expect("analysis");
    assert_eq!(analysis.queued, 3);
    // Six per 15 minutes: three queued jobs take 7.5 minutes.
    assert_eq!(analysis.eta_ms, Some(15 * MINUTE / 2));
    assert_eq!(summary.oldest_queued_ms, Some(now));
}

#[tokio::test]
async fn front_puts_any_queued_job_first_for_every_node() {
    let store = SqliteStore::open_in_memory().expect("store");
    let mut ids = Vec::new();
    for created in 1..=3 {
        let request = fragment_job(created);
        ids.push(request.id.clone());
        store.enqueue_job(request).await.expect("enqueue");
    }
    assert_eq!(listed(&store, "node-a", 10).await, ids);
    assert_eq!(
        store
            .front_background_job(&ids[2], 10)
            .await
            .expect("front"),
        FrontOutcome::Fronted
    );
    // Idempotent while queued.
    assert_eq!(
        store
            .front_background_job(&ids[2], 10)
            .await
            .expect("again"),
        FrontOutcome::Fronted
    );
    let expected = vec![ids[2].clone(), ids[0].clone(), ids[1].clone()];
    assert_eq!(listed(&store, "node-a", 10).await, expected);
    assert_eq!(listed(&store, "node-b", 10).await, expected);
    // The keyset walk keeps the front rank across pages.
    let mut query = candidates("node-a", 10, None);
    query.limit = 1;
    let first = store.job_candidates(query.clone()).await.expect("page");
    assert_eq!(first.jobs[0].id, ids[2]);
    query.after = first.next;
    let second = store.job_candidates(query).await.expect("next page");
    assert_eq!(second.jobs[0].id, ids[0]);
    // The Activity list shows the same order and positions.
    let page = store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Queued),
            limit: 10,
            now_ms: 10,
            ..Default::default()
        })
        .await
        .expect("list");
    assert_eq!(page.total, 3);
    assert_eq!(
        page.rows
            .iter()
            .map(|row| (
                row.job.id.clone(),
                row.position,
                row.front,
                row.group.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            (ids[2].clone(), Some(1), true, "analysis"),
            (ids[0].clone(), Some(2), false, "analysis"),
            (ids[1].clone(), Some(3), false, "analysis"),
        ]
    );
    assert_eq!(page.rows[0].requested_by, "manual");
    // A running job has no queue to move in.
    let job = store
        .background_job(&ids[0])
        .await
        .expect("read")
        .expect("job");
    assert!(matches!(
        store
            .claim_job(claim(&job, "node-a", 11))
            .await
            .expect("claim"),
        ClaimOutcome::Claimed { .. }
    ));
    assert_eq!(
        store
            .front_background_job(&ids[0], 12)
            .await
            .expect("running"),
        FrontOutcome::NotQueued
    );
}

#[tokio::test]
async fn run_on_pins_a_queued_job_to_one_node() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = fragment_job(1);
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("enqueue");
    assert!(store
        .pin_background_job(&id, "node-b", 2)
        .await
        .expect("pin"));
    assert!(listed(&store, "node-a", 3).await.is_empty());
    assert_eq!(listed(&store, "node-b", 3).await, std::slice::from_ref(&id));
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert!(
        !matches!(
            store
                .claim_job(claim(&job, "node-a", 3))
                .await
                .expect("other node"),
            ClaimOutcome::Claimed { .. }
        ),
        "another node cannot claim a pinned job"
    );
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert!(matches!(
        store
            .claim_job(claim(&job, "node-b", 4))
            .await
            .expect("pinned node"),
        ClaimOutcome::Claimed { .. }
    ));
    assert!(
        !store
            .pin_background_job(&id, "node-a", 5)
            .await
            .expect("running"),
        "only queued work moves"
    );
}

#[tokio::test]
async fn a_paused_group_is_never_claimed_until_resumed() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = fragment_job(1);
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("enqueue");
    for key in [job_pause_key(Some("analysis")), job_pause_key(None)] {
        store.put_setting(&key, "true").await.expect("pause");
        assert!(listed(&store, "node-a", 2).await.is_empty(), "{key}");
        let job = store.background_job(&id).await.expect("read").expect("job");
        assert!(
            !matches!(
                store
                    .claim_job(claim(&job, "node-a", 2))
                    .await
                    .expect("claim"),
                ClaimOutcome::Claimed { .. }
            ),
            "{key}"
        );
        store.put_setting(&key, "false").await.expect("resume");
    }
    // Another group's pause leaves this one alone.
    store
        .put_setting(&job_pause_key(Some("dv")), "true")
        .await
        .expect("pause dv");
    assert_eq!(listed(&store, "node-a", 3).await, std::slice::from_ref(&id));
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert!(matches!(
        store
            .claim_job(claim(&job, "node-a", 3))
            .await
            .expect("claim"),
        ClaimOutcome::Claimed { .. }
    ));
}

#[tokio::test]
async fn blocked_rows_are_repeated_node_local_refusals() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("blocked.db");
    let store = SqliteStore::open(&path).expect("store");
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    let now = 10 * 60 * MINUTE;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let request = fragment_job(1);
        ids.push(request.id.clone());
        store.enqueue_job(request).await.expect("enqueue");
    }
    let attempt = |id: &str, fence: i64, node: &str, code: &str, finished: i64| {
        connection
            .execute(
                "INSERT INTO background_job_attempts
                (job_id, fence, claim_id, owner_node_id, owner_boot_id,
                 started_at_ms, resolve_until_ms, finished_at_ms, outcome, error_code)
                 VALUES (?1, ?2, ?1 || ?2, ?3, 'boot', ?4 - 1000, ?4, ?4, 'yielded', ?5)",
                rusqlite::params![id, fence, node, finished, code],
            )
            .expect("seed attempt");
    };
    // Refused twice by node-a: blocked.
    attempt(
        &ids[0],
        1,
        "node-a",
        "worker_source_unavailable",
        now - 3 * MINUTE,
    );
    attempt(
        &ids[0],
        2,
        "node-a",
        "worker_source_unavailable",
        now - 2 * MINUTE,
    );
    // Preempted twice: a transient interruption, not blocked.
    attempt(&ids[1], 1, "node-a", "preempted", now - 3 * MINUTE);
    attempt(&ids[1], 2, "node-a", "preempted", now - 2 * MINUTE);
    // Different nodes: not blocked.
    attempt(
        &ids[2],
        1,
        "node-a",
        "worker_source_unavailable",
        now - 3 * MINUTE,
    );
    attempt(
        &ids[2],
        2,
        "node-b",
        "worker_source_unavailable",
        now - 2 * MINUTE,
    );
    let page = store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Blocked),
            limit: 10,
            now_ms: now,
            ..Default::default()
        })
        .await
        .expect("blocked");
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].job.id, ids[0]);
    assert_eq!(
        page.rows[0].blocked,
        Some(BlockedFacts {
            code: "refused".into(),
            detail: Some("worker_source_unavailable".into()),
            refused_by: Some("node-a".into()),
            suggested_node: None,
        })
    );
    let observation = store.job_overview(now).await.expect("overview");
    assert_eq!(observation.kinds[0].blocked, 1);
}

/// A yield's code is the attempt's recorded reason: the jobs page shows it
/// on each yielded attempt, and two identical refusals from one node block
/// the job while two transient yields (cache maintenance) do not.
#[tokio::test]
async fn a_yield_reason_is_recorded_on_its_attempt() {
    let directory = tempfile::tempdir().expect("directory");
    let store = SqliteStore::open(&directory.path().join("yield.db")).expect("store");
    let now = 10 * 60 * MINUTE;
    let mut ids = Vec::new();
    for code in ["node_local_refusal", "cache_maintenance"] {
        let request = fragment_job(now);
        let id = request.id.clone();
        store.enqueue_job(request).await.expect("enqueue");
        for round in 0..2 {
            let at = now + round * MINUTE;
            let job = store.background_job(&id).await.expect("read").expect("job");
            let ClaimOutcome::Claimed { job } = store
                .claim_job(claim(&job, "node-a", at))
                .await
                .expect("claim")
            else {
                panic!("claimable");
            };
            assert!(store
                .settle_job(SettleJob {
                    token: job.token.expect("running"),
                    now_ms: at,
                    settlement: JobSettlement::Yield {
                        error_code: Some(code.to_owned()),
                        checkpoint: None,
                        not_before_ms: at,
                    },
                })
                .await
                .expect("settle"));
        }
        let attempts = store.job_attempts(&id).await.expect("attempts");
        assert_eq!(attempts.len(), 2);
        for attempt in attempts {
            assert_eq!(attempt.outcome.as_deref(), Some("yielded"));
            assert_eq!(attempt.error_code.as_deref(), Some(code));
        }
        ids.push(id);
    }
    let page = store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Blocked),
            limit: 10,
            now_ms: now + 2 * MINUTE,
            ..Default::default()
        })
        .await
        .expect("blocked");
    assert_eq!(page.total, 1, "cache maintenance is transient");
    assert_eq!(page.rows[0].job.id, ids[0]);
    assert_eq!(
        page.rows[0]
            .blocked
            .as_ref()
            .and_then(|facts| facts.detail.as_deref()),
        Some("node_local_refusal")
    );
}

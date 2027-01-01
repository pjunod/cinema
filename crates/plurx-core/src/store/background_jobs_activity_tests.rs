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
    seed_file_at(1, &connection);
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
        // Failed 25 hours ago: outside `failed_24h`, still a cause, since
        // causes cover every retained failure (the retry acts on them all).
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
    let observation = store.job_overview(now, None).await.expect("overview");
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
        (boom.group, boom.kind.as_str(), boom.count, boom.retry_count),
        ("analysis", "fragment_index_build", 2, 2)
    );
    assert!(boom.retryable);
    assert_eq!(boom.request_only, 0);
    assert_eq!(boom.nodes, ["b"]);
    let gone = summary
        .causes
        .iter()
        .find(|cause| cause.code == "root_gone")
        .expect("library cause");
    assert_eq!(
        (gone.group, gone.count, gone.retry_count, gone.retryable),
        ("library", 1, 0, false)
    );
    assert_eq!(summary.causes.len(), 2);
    // Each group's share of the churn.
    assert_eq!(
        (
            analysis.churn.retries,
            analysis.churn.yields,
            analysis.churn.lost_leases
        ),
        (1, 1, 1)
    );
    assert_eq!(
        (
            library.churn.retries,
            library.churn.yields,
            library.churn.lost_leases
        ),
        (1, 0, 0)
    );
    assert_eq!(group("dv").churn.retries, 0);
}

/// Pace over a queue: the queued count at the group's pace.
#[tokio::test]
async fn overview_eta_is_queued_work_at_the_group_pace() {
    let store = SqliteStore::open_in_memory().expect("store");
    let now = 10 * 60 * MINUTE;
    for _ in 0..3 {
        store.enqueue_job(fragment_job(now)).await.expect("queued");
    }
    let mut observation = store.job_overview(now, None).await.expect("overview");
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
        scan: None,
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
        .pin_background_job(&id, Some("node-b"), 2)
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
            .pin_background_job(&id, Some("node-a"), 5)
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

/// A pause holds background work, never playback: urgent priority and a job
/// a viewer is waiting on are still claimed while their group is paused.
#[tokio::test]
async fn a_pause_never_holds_up_playback() {
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(&job_pause_key(None), "true")
        .await
        .expect("pause all");
    let background = fragment_job(1);
    let mut urgent = fragment_job(1);
    urgent.priority = 3;
    let mut watched = fragment_job(1);
    watched.request.consumer_kind = "playback_fragment".to_owned();
    for request in [&background, &urgent, &watched] {
        store.enqueue_job(request.clone()).await.expect("enqueue");
    }
    let open = listed(&store, "node-a", 2).await;
    assert!(!open.contains(&background.id), "background work waits");
    assert!(open.contains(&urgent.id), "urgent work is never paused");
    assert!(open.contains(&watched.id), "a viewer's job is never paused");
    for id in [&urgent.id, &watched.id] {
        let job = store.background_job(id).await.expect("read").expect("job");
        assert!(matches!(
            store
                .claim_job(claim(&job, "node-a", 2))
                .await
                .expect("claim"),
            ClaimOutcome::Claimed { .. }
        ));
    }
}

/// Front applies once: claiming a fronted job clears its front row, so a
/// later requeue does not jump the queue again.
#[tokio::test]
async fn a_claim_clears_the_front_position() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("front.db");
    let store = SqliteStore::open(&path).expect("store");
    let request = fragment_job(1);
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("enqueue");
    assert_eq!(
        store.front_background_job(&id, 2).await.expect("front"),
        FrontOutcome::Fronted
    );
    let connection = rusqlite::Connection::open(&path).expect("fixture connection");
    let fronted = || -> i64 {
        connection
            .query_row(
                "SELECT COUNT(*) FROM background_job_admin_priorities WHERE job_id = ?1",
                [&id],
                |row| row.get(0),
            )
            .expect("count")
    };
    assert_eq!(fronted(), 1);
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert!(matches!(
        store
            .claim_job(claim(&job, "node-a", 3))
            .await
            .expect("claim"),
        ClaimOutcome::Claimed { .. }
    ));
    assert_eq!(fronted(), 0, "the front was spent on this claim");
}

/// Pins never strand work on a node that left: such a pin is refused, and a
/// queued job's pin can be cleared. The overview counts per node.
#[tokio::test]
async fn a_pin_to_a_removed_node_is_refused_and_a_pin_can_be_cleared() {
    let store = SqliteStore::open_in_memory().expect("store");
    let request = fragment_job(1);
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("enqueue");
    store
        .put_setting("internal.cluster_job_owner_removed.node-gone", "1")
        .await
        .expect("removed");
    assert!(!store
        .pin_background_job(&id, Some("node-gone"), 2)
        .await
        .expect("pin"));
    assert_eq!(listed(&store, "node-a", 2).await, std::slice::from_ref(&id));
    assert!(store
        .pin_background_job(&id, Some("node-b"), 2)
        .await
        .expect("pin"));
    assert!(listed(&store, "node-a", 3).await.is_empty());
    let observation = store.job_overview(3, None).await.expect("overview");
    assert_eq!(
        observation.nodes,
        vec![NodeJobCount {
            node_id: "node-b".into(),
            running: 0,
            queued_pinned: 1
        }]
    );
    assert!(store.pin_background_job(&id, None, 3).await.expect("unpin"));
    assert_eq!(listed(&store, "node-a", 4).await, std::slice::from_ref(&id));
    let observation = store.job_overview(4, None).await.expect("overview");
    assert!(
        observation.nodes.is_empty(),
        "nothing pinned, nothing running"
    );
}

async fn failed_page(
    store: &SqliteStore,
    after: Option<JobListCursor>,
    without_live_retry: bool,
) -> JobListPage {
    store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Failed),
            limit: 1,
            now_ms: 30,
            after,
            without_live_retry,
            ..Default::default()
        })
        .await
        .expect("list")
}

/// Retry-by-cause pages by `(updated_at_ms, id)` and skips failed jobs a
/// later run is already replacing. A `fragment_index_build` job is retried by
/// an analysis request (`enqueue_analysis_request_with`), never by an
/// `admin_retry` waiter, so its live retry is a later request for the same
/// source.
#[tokio::test]
async fn failed_listing_pages_by_keyset_and_skips_live_retries() {
    let (_directory, store, db) = file_store();
    let mut failed = Vec::new();
    for at in [10, 10, 20] {
        let request = fragment_job(1);
        let id = request.id.clone();
        store.enqueue_job(request).await.expect("enqueue");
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
                settlement: JobSettlement::Fail {
                    error_code: "worker_failed".into(),
                },
            })
            .await
            .expect("fail"));
        failed.push(id);
    }
    let mut seen = Vec::new();
    let mut after = None;
    while let Some(row) = failed_page(&store, after.clone(), false)
        .await
        .rows
        .into_iter()
        .next()
    {
        after = Some(JobListCursor {
            updated_at_ms: row.job.updated_at_ms,
            id: row.job.id.clone(),
        });
        seen.push(row.job.id);
        assert!(seen.len() <= 3, "the keyset walk ends");
    }
    let mut tied = [failed[0].clone(), failed[1].clone()];
    tied.sort();
    let expected = vec![failed[2].clone(), tied[0].clone(), tied[1].clone()];
    assert_eq!(seen, expected, "newest first, ties by id, each once");
    // A live retry of the work (a request for the same source made after
    // the failures) hides all three from the next pass: every one of them is
    // being rebuilt by it.
    insert_request(
        &db,
        RequestRow {
            id: "retry",
            mtime: 1,
            component: "fragment_index",
            target: "node-a",
            state: "queued",
            code: None,
            created: 25,
            updated: 25,
        },
    );
    assert!(failed_page(&store, None, true).await.rows.is_empty());
    let shown = failed_page(&store, None, false).await;
    assert_eq!(
        shown.rows[0].retry,
        Some(JobRetry {
            job_id: None,
            state: "queued".to_owned()
        }),
        "a row says it is being retried"
    );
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
    let observation = store.job_overview(now, None).await.expect("overview");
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

/// A store on disk plus a raw connection to seed rows the public API makes
/// only through long flows (failures at given times, later runs).
fn file_store() -> (tempfile::TempDir, SqliteStore, rusqlite::Connection) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("activity.db");
    let store = SqliteStore::open(&path).expect("store");
    let db = rusqlite::Connection::open(&path).expect("fixture connection");
    (directory, store, db)
}

/// File 1, at the revision (size 100, mtime 10) most requests here name.
fn seed_file_one(db: &rusqlite::Connection) {
    seed_file_at(10, db);
}

/// File 1 at `mtime`; [`fragment_job`] names it at 1. A failed build of a
/// file the catalogue does not hold at that revision is not counted.
fn seed_file_at(mtime: i64, db: &rusqlite::Connection) {
    db.execute_batch(&format!(
        "INSERT INTO libraries (id, name, kind, paths) VALUES (1, 'films', 'movies', '[]');
         INSERT INTO items (id, library_id, kind, title, sort_title) VALUES (1, 1, 'movie', 'one', 'one');
         INSERT INTO files (id, item_id, path, size, mtime) VALUES (1, 1, '/one.mkv', 100, {mtime});",
    ))
    .expect("seed file");
}

/// An analysis request for file 1 (size 100) at `mtime`.
struct RequestRow<'a> {
    id: &'a str,
    mtime: i64,
    component: &'a str,
    target: &'a str,
    state: &'a str,
    code: Option<&'a str>,
    created: i64,
    updated: i64,
}

fn insert_request(db: &rusqlite::Connection, row: RequestRow) {
    db.execute(
        "INSERT INTO analysis_requests
           (request_id, file_id, source_size, source_mtime, component, pipeline_version,
            video_identity, requested_generation, expected_predecessor_generation, priority,
            trigger, force_rebuild, target_node_id, state, owner_node_id, fence,
            lease_expires_ms, attempts, not_before_ms, result_cache_key, last_error_code,
            cancel_requested, created_at_ms, updated_at_ms)
         VALUES (?1, 1, 100, ?2, ?3, 'test-pipeline', '', ?1, '', 'normal', 'admin', 0, ?4, ?5,
            NULL, 0, NULL, 0, ?6, NULL, ?7, 0, ?6, ?8)",
        rusqlite::params![
            row.id,
            row.mtime,
            row.component,
            row.target,
            row.state,
            row.created,
            row.code,
            row.updated
        ],
    )
    .expect("seed request");
}

/// A job of `kind` under `dedupe` in `state` (never running), created and
/// last changed at the given times.
#[allow(clippy::too_many_arguments)]
async fn seeded_job(
    store: &SqliteStore,
    db: &rusqlite::Connection,
    kind: &str,
    dedupe: &str,
    state: &str,
    code: Option<&str>,
    created: i64,
    updated: i64,
) -> String {
    let request = fragment_job(1);
    let id = request.id.clone();
    store.enqueue_job(request).await.expect("seed job");
    db.execute(
        "UPDATE background_jobs SET kind = ?2, dedupe_key = ?3, state = ?4, last_error_code = ?5,
           created_at_ms = ?6, updated_at_ms = ?7 WHERE id = ?1",
        rusqlite::params![id, kind, dedupe, state, code, created, updated],
    )
    .expect("seed state");
    id
}

async fn failed_with(store: &SqliteStore, code: &str, without_superseded: bool) -> Vec<JobListRow> {
    store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Failed),
            error_code: Some(code.to_owned()),
            without_superseded,
            limit: 50,
            now_ms: 100 * 24 * 60 * MINUTE,
            ..Default::default()
        })
        .await
        .expect("list")
        .rows
}

fn cause<'a>(summary: &'a ActivitySummary, group: &str, code: &str) -> Option<&'a CauseActivity> {
    summary
        .causes
        .iter()
        .find(|cause| cause.group == group && cause.code == code)
}

/// The cause filter lists every retained failure with that code (no 24-hour
/// window), and a failure whose work later succeeded is superseded: neither
/// counted nor listed by the cause view.
#[tokio::test]
async fn error_code_filter_lists_retained_failures_and_drops_superseded_ones() {
    let (_directory, store, db) = file_store();
    let now = 100 * 24 * 60 * MINUTE;
    let old = seeded_job(
        &store,
        &db,
        "transcode_prepare",
        "old",
        "failed",
        Some("boom"),
        now - 30 * 60 * MINUTE,
        now - 25 * 60 * MINUTE,
    )
    .await;
    let superseded = seeded_job(
        &store,
        &db,
        "transcode_prepare",
        "again",
        "failed",
        Some("boom"),
        now - 10 * MINUTE,
        now - 9 * MINUTE,
    )
    .await;
    let later = seeded_job(
        &store,
        &db,
        "transcode_prepare",
        "again",
        "succeeded",
        None,
        now - 5 * MINUTE,
        now - 4 * MINUTE,
    )
    .await;
    seeded_job(
        &store,
        &db,
        "transcode_prepare",
        "other",
        "failed",
        Some("other_code"),
        now - MINUTE,
        now - MINUTE,
    )
    .await;

    let listed = failed_with(&store, "boom", true).await;
    assert_eq!(
        listed
            .iter()
            .map(|row| row.job.id.clone())
            .collect::<Vec<_>>(),
        vec![old.clone()],
        "only that code, the 25-hour-old failure included, the superseded one left out"
    );
    assert_eq!(listed[0].retry, None);
    let everything = failed_with(&store, "boom", false).await;
    let shown = everything
        .iter()
        .find(|row| row.job.id == superseded)
        .expect("superseded row without the filter");
    assert_eq!(
        shown.retry,
        Some(JobRetry {
            job_id: Some(later.clone()),
            state: "succeeded".to_owned()
        })
    );
    assert_eq!(
        store.latest_job_run(&superseded).await.expect("run"),
        Some(JobRetry {
            job_id: Some(later),
            state: "succeeded".to_owned()
        })
    );
    assert_eq!(store.latest_job_run(&old).await.expect("run"), None);

    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let boom = cause(&summary, "prep", "boom").expect("boom");
    assert_eq!((boom.count, boom.retry_count), (1, 1));
    assert_eq!(
        cause(&summary, "prep", "other_code").map(|cause| cause.count),
        Some(1)
    );
}

/// `retry_count` is what a cause retry acts on: kinds that take the
/// administrator retry, without a live later run.
#[tokio::test]
async fn retry_count_leaves_out_kinds_without_retry_and_live_retries() {
    let (_directory, store, db) = file_store();
    let now = 100 * 24 * 60 * MINUTE;
    for dedupe in ["a", "b"] {
        seeded_job(
            &store,
            &db,
            "transcode_prepare",
            dedupe,
            "failed",
            Some("worker_failed"),
            now - 10 * MINUTE,
            now - 9 * MINUTE,
        )
        .await;
    }
    // Same group and code, a kind the administrator retry does not take.
    seeded_job(
        &store,
        &db,
        "encoded_output_prepare",
        "c",
        "failed",
        Some("worker_failed"),
        now - 10 * MINUTE,
        now - 9 * MINUTE,
    )
    .await;
    // "b" is being retried.
    let retry = seeded_job(
        &store,
        &db,
        "transcode_prepare",
        "b",
        "queued",
        None,
        now - 2 * MINUTE,
        now - 2 * MINUTE,
    )
    .await;

    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let failed = cause(&summary, "prep", "worker_failed").expect("cause");
    assert_eq!((failed.count, failed.retry_count), (3, 1));
    assert!(failed.retryable);
    assert_eq!(
        failed.kind, "transcode_prepare",
        "the kind with most failures"
    );

    let retryable = store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Failed),
            error_code: Some("worker_failed".to_owned()),
            retryable_only: true,
            without_live_retry: true,
            without_superseded: true,
            limit: 50,
            now_ms: now,
            ..Default::default()
        })
        .await
        .expect("list")
        .rows;
    assert_eq!(retryable.len(), 1, "what a cause retry acts on");
    assert_eq!(retryable[0].job.dedupe_key, "a");
    let rows = failed_with(&store, "worker_failed", false).await;
    let being_retried = rows
        .iter()
        .find(|row| row.job.dedupe_key == "b")
        .expect("row");
    assert_eq!(
        being_retried.retry,
        Some(JobRetry {
            job_id: Some(retry),
            state: "queued".to_owned()
        })
    );

    // Once nothing is retryable the cause offers no retry.
    db.execute(
        "DELETE FROM background_jobs WHERE kind = 'transcode_prepare'",
        [],
    )
    .expect("clear");
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let failed = cause(&summary, "prep", "worker_failed").expect("cause");
    assert_eq!((failed.count, failed.retry_count), (1, 0));
    assert!(!failed.retryable);
    assert_eq!(failed.kind, "encoded_output_prepare");
}

/// A `fragment_index_build` failure's later run is a later analysis request
/// for the same source; when that succeeds the failure leaves the causes.
#[tokio::test]
async fn a_fragment_failure_is_retried_and_superseded_by_a_later_request() {
    let (_directory, store, db) = file_store();
    seed_file_at(1, &db);
    let now = 100 * 24 * 60 * MINUTE;
    let failed = seeded_job(
        &store,
        &db,
        "fragment_index_build",
        "fragment",
        "failed",
        Some("index_budget_exceeded"),
        now - 10 * MINUTE,
        now - 9 * MINUTE,
    )
    .await;
    // A request from before the failure is not a later run.
    insert_request(
        &db,
        RequestRow {
            id: "earlier",
            mtime: 1,
            component: "fragment_index",
            target: "node-a",
            state: "cancelled",
            code: None,
            created: now - 11 * MINUTE,
            updated: now - 11 * MINUTE,
        },
    );
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let budget = cause(&summary, "analysis", "index_budget_exceeded").expect("cause");
    assert_eq!((budget.count, budget.retry_count), (1, 1));
    assert_eq!(store.latest_job_run(&failed).await.expect("run"), None);

    insert_request(
        &db,
        RequestRow {
            id: "retry",
            mtime: 1,
            component: "fragment_index",
            target: "node-a",
            state: "submitted",
            code: None,
            created: now - 2 * MINUTE,
            updated: now - 2 * MINUTE,
        },
    );
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let budget = cause(&summary, "analysis", "index_budget_exceeded").expect("cause");
    assert_eq!((budget.count, budget.retry_count), (1, 0), "a live retry");
    assert_eq!(
        store.latest_job_run(&failed).await.expect("run"),
        Some(JobRetry {
            job_id: None,
            state: "running".to_owned()
        })
    );

    db.execute(
        "UPDATE analysis_requests SET state = 'ready' WHERE request_id = 'retry'",
        [],
    )
    .expect("ready");
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    assert!(cause(&summary, "analysis", "index_budget_exceeded").is_none());
    assert!(failed_with(&store, "index_budget_exceeded", true)
        .await
        .is_empty());
}

/// A failed analysis request that never had a job is a cause of the
/// analysis group, and a cause retry finds it; a later request for the same
/// source retries it and, once ready, supersedes it.
#[tokio::test]
async fn request_only_analysis_failures_are_causes_until_a_later_request_succeeds() {
    let (_directory, store, db) = file_store();
    seed_file_one(&db);
    let now = 100 * 24 * 60 * MINUTE;
    insert_request(
        &db,
        RequestRow {
            id: "markers",
            mtime: 10,
            component: "skip_markers",
            target: "",
            state: "failed",
            code: Some("source_unavailable"),
            created: now - 10 * MINUTE,
            updated: now - 9 * MINUTE,
        },
    );
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let unavailable = cause(&summary, "analysis", "source_unavailable").expect("cause");
    assert_eq!(
        (
            unavailable.kind.as_str(),
            unavailable.count,
            unavailable.retry_count,
            unavailable.request_only
        ),
        ("skip_markers", 1, 1, 1)
    );
    // A skip-marker request names no node (any node may run it).
    assert!(unavailable.nodes.is_empty());
    assert_eq!(
        store
            .analysis_request_failures("source_unavailable", None, None, 10, None)
            .await
            .expect("failures"),
        vec![RequestFailure {
            request_id: "markers".to_owned(),
            updated_at_ms: now - 9 * MINUTE,
        }]
    );
    assert!(store
        .analysis_request_failures("other", None, None, 10, None)
        .await
        .expect("failures")
        .is_empty());
    // Never listed as a job.
    assert!(failed_with(&store, "source_unavailable", false)
        .await
        .is_empty());

    insert_request(
        &db,
        RequestRow {
            id: "markers-again",
            mtime: 10,
            component: "skip_markers",
            target: "",
            state: "queued",
            code: None,
            created: now - 2 * MINUTE,
            updated: now - 2 * MINUTE,
        },
    );
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let unavailable = cause(&summary, "analysis", "source_unavailable").expect("cause");
    assert_eq!((unavailable.count, unavailable.retry_count), (1, 0));
    assert!(store
        .analysis_request_failures("source_unavailable", None, None, 10, None)
        .await
        .expect("failures")
        .is_empty());

    db.execute(
        "UPDATE analysis_requests SET state = 'ready' WHERE request_id = 'markers-again'",
        [],
    )
    .expect("ready");
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    assert!(cause(&summary, "analysis", "source_unavailable").is_none());
}

/// Per-group churn, and an ETA that counts only queued work that can start.
#[tokio::test]
async fn group_eta_leaves_out_blocked_work_and_churn_is_per_group() {
    let store = SqliteStore::open_in_memory().expect("store");
    let now = 10 * 60 * MINUTE;
    for _ in 0..3 {
        store.enqueue_job(fragment_job(now)).await.expect("queued");
    }
    let mut observation = store.job_overview(now, None).await.expect("overview");
    for row in &mut observation.kinds {
        if row.kind == "fragment_index_build" {
            row.blocked = 1;
        }
    }
    let window = |kind: &str, retries: i64, yields: i64| KindAttemptWindow {
        kind: kind.into(),
        paced: 6,
        retries,
        yields,
        lost_leases: 0,
        succeeded: 6,
        failed: 0,
        cancelled: 0,
        last: None,
        nodes: Vec::new(),
        scan: None,
    };
    observation
        .attempts
        .push(window("fragment_index_build", 2, 0));
    observation.attempts.push(window("dv_refit", 0, 3));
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
    assert_eq!((analysis.queued, analysis.blocked), (3, 1));
    // Six per 15 minutes: the two that can start take five minutes.
    assert_eq!(analysis.eta_ms, Some(5 * MINUTE));
    assert_eq!((analysis.churn.retries, analysis.churn.yields), (2, 0));
    assert_eq!(
        (group("dv").churn.retries, group("dv").churn.yields),
        (0, 3)
    );
    assert_eq!((summary.churn.retries, summary.churn.yields), (2, 3));
}

/// Draining declines new work of the group at admission, keeps its queue
/// running, and never declines a viewer's request; analysis requests are
/// declined the same way.
#[tokio::test]
async fn a_draining_group_declines_new_work_and_keeps_its_queue() {
    use crate::error::{AnalysisAdmissionRefusal, StoreError};
    use crate::store::fragment_index_cluster::{ClusterFragmentIndexStore, NewAnalysisRequest};

    let (_directory, store, db) = file_store();
    let queued = fragment_job(1);
    let id = queued.id.clone();
    assert!(matches!(
        store.enqueue_job(queued).await.expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    for key in [job_drain_key(Some("analysis")), job_drain_key(None)] {
        store.put_setting(&key, "true").await.expect("drain");
        assert!(
            matches!(
                store.enqueue_job(fragment_job(2)).await.expect("enqueue"),
                EnqueueOutcome::GroupDraining
            ),
            "{key}"
        );
        store.put_setting(&key, "false").await.expect("undrain");
    }
    store
        .put_setting(&job_drain_key(Some("analysis")), "true")
        .await
        .expect("drain");
    // A viewer waits on urgent work: never declined.
    let mut urgent = fragment_job(2);
    urgent.priority = 3;
    assert!(matches!(
        store.enqueue_job(urgent).await.expect("urgent"),
        EnqueueOutcome::Accepted { .. }
    ));
    let mut playback = fragment_job(2);
    playback.request.consumer_kind = "playback_fragment".to_owned();
    assert!(matches!(
        store.enqueue_job(playback).await.expect("playback"),
        EnqueueOutcome::Accepted { .. }
    ));
    // Queued work is still claimed.
    assert!(listed(&store, "node-a", 3).await.contains(&id));
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert!(matches!(
        store
            .claim_job(claim(&job, "node-a", 3))
            .await
            .expect("claim"),
        ClaimOutcome::Claimed { .. }
    ));

    seed_file_one(&db);
    let analysis = NewAnalysisRequest {
        request_id: "drained".to_owned(),
        file_id: 1,
        source_size: 100,
        source_mtime: 10,
        component: "skip_markers".to_owned(),
        pipeline_version: "test-pipeline".to_owned(),
        video_identity: String::new(),
        requested_generation: "test-generation".to_owned(),
        priority: "normal".to_owned(),
        trigger: "admin".to_owned(),
        force_rebuild: false,
        target_node_id: String::new(),
        not_before_ms: 4,
        created_at_ms: 4,
    };
    assert!(matches!(
        store.enqueue_analysis_request(&analysis).await,
        Err(StoreError::AnalysisAdmission(
            AnalysisAdmissionRefusal::Draining
        ))
    ));
    // Another group's drain leaves analysis alone.
    store
        .put_setting(&job_drain_key(Some("analysis")), "false")
        .await
        .expect("undrain");
    store
        .put_setting(&job_drain_key(Some("dv")), "true")
        .await
        .expect("drain dv");
    assert!(matches!(
        store.enqueue_job(fragment_job(5)).await.expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    store
        .enqueue_analysis_request(&analysis)
        .await
        .expect("accepted once analysis is not draining");
}

/// An `analysis` waiter tying `job` to the analysis request it served.
fn served_by(db: &rusqlite::Connection, job: &str, request: &str) {
    db.execute(
        "INSERT INTO background_job_waiters
           (request_scope, request_id, request_digest, job_id, consumer_kind, consumer_ref,
            priority, state, receipt_expires_ms, created_at_ms, updated_at_ms)
         VALUES ('analysis', ?2, ?3, ?1, 'analysis', ?2, 1, 'failed', 9000000000000, 1, 1)",
        rusqlite::params![job, request, "b".repeat(64)],
    )
    .expect("seed waiter");
}

/// The `index_budget_exceeded` analysis cause's `(count, retry_count)`.
async fn budget_cause(store: &SqliteStore, now: i64) -> (i64, i64) {
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let cause = cause(&summary, "analysis", "index_budget_exceeded").expect("cause");
    (cause.count, cause.retry_count)
}

/// A `fragment_index_build` failure's later run is a request for the same
/// work: one that resolved to the job's artifact, or an unresolved one that
/// repeats the video identity and pipeline of a request the job served (the
/// build is node-independent, so another target node is the same work). A
/// request for another identity, or one that resolved to another artifact,
/// neither retries nor supersedes it.
#[tokio::test]
async fn a_fragment_failure_is_not_superseded_by_a_request_for_other_work() {
    let (_directory, store, db) = file_store();
    seed_file_at(1, &db);
    let now = 100 * 24 * 60 * MINUTE;
    let failed = seeded_job(
        &store,
        &db,
        "fragment_index_build",
        "fragment:c",
        "failed",
        Some("index_budget_exceeded"),
        now - 10 * MINUTE,
        now - 9 * MINUTE,
    )
    .await;
    let request = |id: &'static str, target: &'static str, state: &'static str| RequestRow {
        id,
        mtime: 1,
        component: "fragment_index",
        target,
        state,
        code: None,
        created: now - 2 * MINUTE,
        updated: now - 2 * MINUTE,
    };
    let identity = |id: &str, video: &str| {
        db.execute(
            "UPDATE analysis_requests SET video_identity = ?2 WHERE request_id = ?1",
            rusqlite::params![id, video],
        )
        .expect("identity");
    };
    insert_request(
        &db,
        RequestRow {
            created: now - 11 * MINUTE,
            updated: now - 9 * MINUTE,
            ..request("served", "node-a", "failed")
        },
    );
    identity("served", "dv-stripped");
    served_by(&db, &failed, "served");
    // Another video identity, unresolved: other work.
    insert_request(&db, request("other-identity", "node-a", "queued"));
    identity("other-identity", "copy");
    // Resolved to another artifact, even for the same identity: other work.
    insert_request(&db, request("other-artifact", "node-a", "ready"));
    identity("other-artifact", "dv-stripped");
    db.execute(
        "UPDATE analysis_requests SET result_cache_key = ?1 WHERE request_id = 'other-artifact'",
        ["e".repeat(64)],
    )
    .expect("other artifact");
    assert_eq!(budget_cause(&store, now).await, (1, 1));
    assert_eq!(store.latest_job_run(&failed).await.expect("run"), None);

    // The same identity and pipeline on another node is the same build.
    insert_request(&db, request("same-work", "node-b", "queued"));
    identity("same-work", "dv-stripped");
    assert_eq!(budget_cause(&store, now).await, (1, 0), "a live retry");
    assert_eq!(
        store.latest_job_run(&failed).await.expect("run"),
        Some(JobRetry {
            job_id: None,
            state: "queued".to_owned()
        })
    );
    // Resolved to this job's artifact and ready: superseded.
    db.execute(
        "UPDATE analysis_requests SET state = 'ready', result_cache_key = ?1 WHERE request_id = 'same-work'",
        ["c".repeat(64)],
    )
    .expect("ready");
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    assert!(cause(&summary, "analysis", "index_budget_exceeded").is_none());
}

/// A failed `subtitle_source` request is the Subtitles group's (its
/// `subtitle_extract` job is counted there) and the analysis reopen refuses
/// that component: it is never a request-only Analysis cause.
#[tokio::test]
async fn subtitle_source_failures_are_not_analysis_causes() {
    let (_directory, store, db) = file_store();
    let now = 100 * 24 * 60 * MINUTE;
    insert_request(
        &db,
        RequestRow {
            id: "subtitles",
            mtime: 10,
            component: "subtitle_source",
            target: "",
            state: "failed",
            code: Some("extract_failed"),
            created: now - 10 * MINUTE,
            updated: now - 9 * MINUTE,
        },
    );
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    assert!(cause(&summary, "analysis", "extract_failed").is_none());
    assert!(store
        .analysis_request_failures("extract_failed", None, None, 10, None)
        .await
        .expect("failures")
        .is_empty());
}

/// Work that fails again on retry is counted once, as its newest failure:
/// the older failure is superseded by the later run, and only the newest
/// one is listed and offered for retry. The same holds for request-only
/// analysis failures.
#[tokio::test]
async fn a_failure_whose_retry_failed_again_is_counted_once() {
    let (_directory, store, db) = file_store();
    seed_file_one(&db);
    let now = 100 * 24 * 60 * MINUTE;
    let mut newest = String::new();
    for attempt in 0..3 {
        newest = seeded_job(
            &store,
            &db,
            "transcode_prepare",
            "again",
            "failed",
            Some("boom"),
            now - (30 - 10 * attempt) * MINUTE,
            now - (29 - 10 * attempt) * MINUTE,
        )
        .await;
        let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
        let boom = cause(&summary, "prep", "boom").expect("boom");
        assert_eq!((boom.count, boom.retry_count), (1, 1), "attempt {attempt}");
    }
    let listed = failed_with(&store, "boom", true).await;
    assert_eq!(
        listed
            .iter()
            .map(|row| row.job.id.clone())
            .collect::<Vec<_>>(),
        vec![newest.clone()]
    );
    let retryable = store
        .list_job_rows(JobListQuery {
            state: Some(JobListState::Failed),
            error_code: Some("boom".to_owned()),
            retryable_only: true,
            without_live_retry: true,
            without_superseded: true,
            limit: 50,
            now_ms: now,
            ..Default::default()
        })
        .await
        .expect("list")
        .rows;
    assert_eq!(retryable.len(), 1);
    assert_eq!(retryable[0].job.id, newest);
    // Every row still shows its own newest later run.
    assert_eq!(failed_with(&store, "boom", false).await.len(), 3);

    for (id, created) in [("markers", 20), ("markers-again", 10)] {
        insert_request(
            &db,
            RequestRow {
                id,
                mtime: 10,
                component: "skip_markers",
                target: "",
                state: "failed",
                code: Some("source_unavailable"),
                created: now - created * MINUTE,
                updated: now - (created - 1) * MINUTE,
            },
        );
    }
    let summary = summarize_activity(&store.job_overview(now, None).await.expect("overview"));
    let unavailable = cause(&summary, "analysis", "source_unavailable").expect("cause");
    assert_eq!((unavailable.count, unavailable.retry_count), (1, 1));
    assert_eq!(
        store
            .analysis_request_failures("source_unavailable", None, None, 10, None)
            .await
            .expect("failures")
            .iter()
            .map(|failure| failure.request_id.as_str())
            .collect::<Vec<_>>(),
        vec!["markers-again"]
    );
}

/// The query plan of `sql` (with JSON body `body` as `$1`), one line per step.
fn plan(db: &rusqlite::Connection, sql: &str, body: &str) -> String {
    let mut statement = db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("explain");
    let rows = statement
        .query_map([body], |row| row.get::<_, String>(3))
        .expect("plan rows");
    rows.map(|row| row.expect("plan row"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn activity_fragment_labels_seek_by_key_and_preserve_full_uri_and_file_precedence() {
    use super::background_jobs_observation::{job_list_sql, LABELS_SQL};
    let (_directory, store, db) = file_store();
    db.execute_batch(
        "INSERT INTO libraries (id, name, kind, paths) VALUES
          (1, 'films', 'movies', '[]'), (2, 'override', 'movies', '[]');
         INSERT INTO items (id, library_id, kind, title, sort_title) VALUES
          (1, 1, 'movie', 'artifact film', 'artifact film'),
          (2, 2, 'movie', 'explicit film', 'explicit film');
         INSERT INTO files (id, item_id, path, size, mtime) VALUES
          (1, 1, '/artifact.mkv', 100, 10), (2, 2, '/explicit.mkv', 100, 10);",
    )
    .expect("seed two catalogue identities");
    for key in ["key", "é 🪐"] {
        db.execute(
            "INSERT INTO cluster_fragment_index_artifacts
              (cache_key, file_id, source_size, source_mtime, source_sha256, pipeline_sha256,
               blob_sha256, bytes, built_by_node_id, built_at_ms)
             VALUES (?1, 1, 100, 10, 'source', 'pipeline', 'blob', 1, 'fixture', 1)",
            [key],
        )
        .expect("seed keyed artifacts");
    }

    let mut expected = std::collections::BTreeMap::new();
    let cases = [
        (
            "match",
            "artifact_hydrate",
            Some("fragment:key"),
            None,
            Some("artifact film"),
            "films",
            Some(1),
        ),
        (
            "nul",
            "artifact_hydrate",
            Some("fragment:é 🪐"),
            None,
            Some("artifact film"),
            "films",
            Some(1),
        ),
        (
            "invalid-prefix",
            "artifact_hydrate",
            Some("artwork:key"),
            None,
            None,
            "override",
            None,
        ),
        (
            "wrong-kind",
            "fragment_index_build",
            Some("fragment:key"),
            None,
            None,
            "override",
            None,
        ),
        (
            "missing",
            "artifact_hydrate",
            Some("fragment:missing"),
            None,
            None,
            "override",
            None,
        ),
        (
            "null",
            "artifact_hydrate",
            None,
            None,
            None,
            "override",
            None,
        ),
        (
            "explicit",
            "artifact_hydrate",
            Some("fragment:key"),
            Some(2),
            Some("explicit film"),
            "override",
            Some(2),
        ),
    ];
    for (label, kind, uri, file, title, library, item) in cases {
        let id = seeded_job(&store, &db, kind, label, "queued", None, 1, 1).await;
        let payload = serde_json::json!({"artifact_key": uri, "file_id": file, "library_id": 2});
        db.execute(
            "UPDATE background_jobs SET payload_json = ?1 WHERE id = ?2",
            rusqlite::params![payload.to_string(), id],
        )
        .expect("seed retained payload");
        expected.insert(id, (title, library, item));
    }
    let ids = expected.keys().cloned().collect::<Vec<_>>();
    let body = serde_json::json!({"ids": ids, "limit": 20, "offset": 0, "now_ms": 2,
        "retryable_only": false, "without_live_retry": false, "without_superseded": false})
    .to_string();
    let queries = [
        LABELS_SQL.to_owned(),
        job_list_sql(Some(JobListState::All), "0", false),
        job_list_sql(Some(JobListState::Active), "0", false),
        job_list_sql(Some(JobListState::Finished), "0", true),
    ];
    for sql in queries {
        let detail = plan(&db, &sql, &body);
        assert!(
            detail.contains("SEARCH artifact USING INDEX sqlite_autoindex_cluster_fragment_index_artifacts_1 (cache_key=?)")
                && !detail.contains("SCAN artifact"),
            "{detail}"
        );
    }

    let labels = store.job_labels(&ids).await.expect("native labels");
    assert_eq!(labels.len(), expected.len());
    for row in labels {
        let (title, library, _) = expected[&row.id];
        assert_eq!(
            (row.title.as_deref(), row.library.as_deref()),
            (title, Some(library))
        );
    }
    let page = store
        .list_job_rows(JobListQuery {
            limit: 20,
            now_ms: 2,
            ..Default::default()
        })
        .await
        .expect("native list");
    assert_eq!(page.rows.len(), expected.len());
    assert_eq!(usize::try_from(page.total).expect("total"), expected.len());
    for row in page.rows {
        let (title, library, item) = expected[&row.job.id];
        assert_eq!(
            (row.title.as_deref(), row.library.as_deref(), row.item_id),
            (title, Some(library), item)
        );
    }
}

/// The later-run lookups seek on their indexes rather than scanning every
/// job of a kind or every analysis request per failure, in the overview's
/// causes, the request-only causes and the list.
#[tokio::test]
async fn later_run_lookups_use_their_indexes() {
    use super::background_jobs_observation::{causes_sql, job_list_sql, request_causes_sql};
    let (_directory, _store, db) = file_store();
    let body = r#"{"cause_limit": 128, "limit": 50, "offset": 0, "now_ms": 1,
        "retryable_only": 0, "without_live_retry": 0, "without_superseded": 0}"#;
    let causes = plan(&db, &causes_sql(), body);
    assert!(causes.contains("background_jobs_later_run"), "{causes}");
    assert!(causes.contains("analysis_requests_later_run"), "{causes}");
    let requests = plan(&db, &request_causes_sql(), body);
    assert!(
        requests.contains("analysis_requests_later_run"),
        "{requests}"
    );
    for run_filters in [false, true] {
        let list = plan(
            &db,
            &job_list_sql(Some(JobListState::Failed), "0", run_filters),
            body,
        );
        assert!(list.contains("background_jobs_later_run"), "{list}");
    }
}

/// `enqueue_continuation` is admitted while the group drains, where the
/// same job as new work is declined.
#[tokio::test]
async fn a_continuation_is_admitted_while_its_group_drains() {
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(&job_drain_key(Some("analysis")), "true")
        .await
        .expect("drain");
    assert!(matches!(
        store.enqueue_job(fragment_job(1)).await.expect("new work"),
        EnqueueOutcome::GroupDraining
    ));
    assert!(matches!(
        store
            .enqueue_continuation(fragment_job(1), "accepted-request")
            .await
            .expect("continuation"),
        EnqueueOutcome::Accepted { .. }
    ));
}

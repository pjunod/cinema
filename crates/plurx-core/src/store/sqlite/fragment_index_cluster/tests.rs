use crate::queue_fixture::QueueFixture;
use crate::store::cluster_fragment_index_key;
const MAX_ACTIVE_JOBS: i64 = 4_096;
const QUEUE_ELIGIBILITY_MS: i64 = 6 * 60 * 60 * 1_000;

/// Domain adapters no longer reopen execution rows. The shared queue's
/// per-interest ledger supplies both counters and history; runtime coverage
/// is `background_jobs_fragment_retry_keeps_its_window_history_and_configured_limit`.
#[test]
fn every_attempts_reset_resets_the_attempt_history() {
    const SOURCE: &str = include_str!("../fragment_index_cluster.rs");
    let production = SOURCE
        .split_once("\n#[cfg(test)]")
        .expect("test boundary")
        .0;
    assert!(
        !production.contains("cluster_fragment_index_jobs.attempts END"),
        "a domain adapter must not reset the common execution budget"
    );
    let shared = include_str!("../../background_jobs_schema.sql");
    assert!(shared.contains("SELECT MAX(interest.failed_attempts"));
    assert!(shared.contains("SELECT interest.attempt_errors"));
}

use std::collections::HashSet;

use super::*;
use crate::store::fragment_index_cluster::{
    analysis_backoff_ms, analysis_canonical_cte, analysis_summary_cte,
    cluster_fragment_index_generation_key,
};
use crate::store::SettingsStore;

#[test]
fn full_migration_chain_bounds_both_fragment_prune_statements() {
    // Prefixes cross both analysis_requests rebuilds and the pre-index
    // upgrade. Never substitute a hand-written table fixture here.
    for prefix in [0, 40, 61, super::super::MIGRATIONS.len() - 1] {
        let conn = Connection::open_in_memory().expect("migration fixture");
        for migration in super::super::MIGRATIONS.iter().take(prefix) {
            conn.execute_batch(migration).expect("historical schema");
        }
        for migration in super::super::MIGRATIONS.iter().skip(prefix) {
            conn.execute_batch(migration).expect("remaining migration");
        }
        crate::store::fragment_prune_tests::assert_plans_and_work(
            &conn,
            crate::store::FRAGMENT_PRUNE_CANDIDATES,
            crate::store::FRAGMENT_PRUNE_TERMINAL_JOBS,
        );
    }
}

async fn seed_files(store: &SqliteStore) {
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO libraries (id, name, kind, paths) VALUES (1, 'films', 'movies', '[]')",
                [],
            )?;
            conn.execute(
                "INSERT INTO items (id, library_id, kind, title, sort_title)
                     VALUES (1, 1, 'movie', 'one', 'one'), (2, 1, 'movie', 'two', 'two')",
                [],
            )?;
            conn.execute(
                "INSERT INTO files (id, item_id, path, size, mtime)
                     VALUES (1, 1, '/one.mkv', 100, 10), (2, 2, '/two.mkv', 100, 20)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("seed files");
}

async fn explain(store: &SqliteStore, sql: String) -> Vec<String> {
    store
        .with_read(move |conn| {
            let mut statement = conn.prepare(&sql)?;
            let details = statement
                .query_map([], |row| row.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(Into::into);
            details
        })
        .await
        .expect("query plan")
}

#[tokio::test]
async fn analysis_projections_use_the_result_key_history_index() {
    let store = SqliteStore::open_in_memory().expect("store");
    for (name, cte, relation) in [
        ("history", analysis_canonical_cte("NULL"), "classified"),
        (
            "summary",
            analysis_summary_cte("NULL"),
            "summary_classified",
        ),
    ] {
        let details = explain(
            &store,
            format!("EXPLAIN QUERY PLAN {cte} SELECT COUNT(*) FROM {relation}"),
        )
        .await;
        assert!(
            details.iter().any(|detail| {
                // The cleanup index is also a covering result-key/target probe.
                // Either index bounds this lookup after the append-only upgrade.
                (detail.contains("analysis_requests_result_history")
                    || detail.contains("analysis_requests_result_target_force"))
                    && detail.contains("result_cache_key=?")
            }),
            "{name} must probe standalone jobs by result cache key: {details:?}"
        );
        if name == "summary" {
            assert!(
                details.iter().any(|detail| {
                    detail.contains("SEARCH newer") && detail.contains("result_cache_key=?")
                }),
                "summary must seek newer requests by cache key: {details:?}"
            );
            assert!(
                details.iter().any(|detail| {
                    detail.contains("SEARCH fallback") && detail.contains("request_id=?")
                }),
                "summary must seek fallback request IDs: {details:?}"
            );
        }
    }
}

/// The canonical relation covers every retained request, so an attempt lookup
/// in it runs once per request in history instead of once per returned row.
#[tokio::test]
async fn analysis_history_reads_attempts_only_for_the_returned_page() {
    let store = SqliteStore::open_in_memory().expect("store");
    let canonical = analysis_canonical_cte("NULL");
    let relation = explain(
        &store,
        format!(
            "EXPLAIN QUERY PLAN {canonical}
             SELECT {ANALYSIS_HISTORY_COLS} FROM classified"
        ),
    )
    .await;
    assert!(
        relation.iter().any(|detail| detail.contains("request")),
        "the relation must still read requests: {relation:?}"
    );
    assert!(
        !relation.iter().any(|detail| detail.contains("attempt")),
        "the unpaged relation must not look up attempts: {relation:?}"
    );
    let page = explain(
        &store,
        format!(
            "EXPLAIN QUERY PLAN {canonical}, page AS (
               SELECT {ANALYSIS_HISTORY_COLS} FROM classified LIMIT 10)
             SELECT {ANALYSIS_HISTORY_PAGE_COLS} FROM page"
        ),
    )
    .await;
    let lookups = page
        .iter()
        .filter(|detail| detail.contains("attempt"))
        .collect::<Vec<_>>();
    assert!(
        !lookups.is_empty(),
        "the page must resolve attempts: {page:?}"
    );
    assert!(
        lookups
            .iter()
            .all(|detail| detail.contains("SEARCH attempt") && detail.contains("request_id=?")),
        "each page lookup must seek one request's attempts: {page:?}"
    );
}

#[tokio::test]
async fn analysis_summary_preserves_request_ranking_and_attention_ties() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    // Seed legacy rows directly to exercise cache-key collisions and negative timestamps.
    store
        .with_conn(|conn| {
            conn.execute_batch(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, target_node_id, state, fence, attempts, not_before_ms,
                       last_error_code, created_at_ms, updated_at_ms)
                     VALUES ('collision', 1, 100, 10, 'source', 'pipeline', 'node-a',
                             'failed', 1, 1, 0, 'source_deleted', 0, 100),
                            ('shared', 1, 100, 10, 'source', 'pipeline', 'node-a',
                             'running', 1, 0, 0, '', 0, 20),
                            ('', 2, 100, 20, 'source', 'pipeline', 'node-a',
                             'failed', 1, 1, 0, 'empty_key', 0, 40);
                 INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts, not_before_ms,
                       result_cache_key, last_error_code, created_at_ms, updated_at_ms)
                     VALUES ('collision', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'failed', 1, 1, 0, NULL, 'legacy', 0, -1),
                            ('linked', 1, 100, 11, 'fragment_index', 1,
                             'node-a', 'submitted', 1, 0, 0, 'collision', '', 0, -2),
                            ('a-tie', 1, 100, 12, 'fragment_index', 1,
                             'node-a', 'submitted', 1, 0, 0, 'shared', '', 0, 10),
                            ('z-tie', 1, 100, 13, 'fragment_index', 1,
                             'node-a', 'submitted', 1, 0, 0, 'shared', '', 0, 10),
                            ('empty', 1, 100, 14, 'fragment_index', 1,
                             'node-a', 'submitted', 1, 0, 0, '', '', 0, 30);",
            )?;
            Ok(())
        })
        .await
        .expect("seed summary history");

    store
        .with_read(|conn| {
            let summary = analysis_summary_cte("NULL");
            let sql = format!(
                "{summary}
                 SELECT state, updated_at_ms FROM summary_canonical WHERE row_key = ?1"
            );
            let mut statement = conn.prepare(&sql)?;
            for (key, state, time) in [
                ("request:collision", "failed", None),
                ("request:linked", "submitted", Some(-2)),
                ("request:a-tie", "submitted", Some(10)),
                ("request:z-tie", "running", Some(20)),
                ("request:empty", "failed", Some(40)),
            ] {
                let row: (String, Option<i64>) =
                    statement.query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))?;
                assert_eq!(row, (state.to_owned(), time), "{key}");
            }
            Ok(())
        })
        .await
        .expect("summary request rows");

    let summary = store.analysis_status_summary(None).await.expect("summary");
    assert_eq!(summary.total, 6);
    assert_eq!(summary.working, 3);
    assert_eq!(summary.attention, 3);
    assert_eq!(summary.latest_error_code, "empty_key");
    // The empty-key job and its request tie on timestamp and error code.
    // The job's row key sorts first, so the summary reports the job's file ID.
    assert_eq!(summary.latest_error_file_id, 2);
    assert_eq!(summary.latest_error_updated_at_ms, 40);
}

#[tokio::test]
async fn terminal_retention_uses_the_terminal_identity_index() {
    let store = SqliteStore::open_in_memory().expect("store");
    let details = explain(
        &store,
        "EXPLAIN QUERY PLAN
             SELECT candidate.request_id FROM analysis_requests candidate
              WHERE candidate.state IN ('ready', 'failed', 'cancelled')
                AND candidate.request_id <> 'new-request'
                AND (candidate.force_rebuild = 1
                  OR NOT EXISTS (SELECT 1 FROM files
                       WHERE files.id = candidate.file_id
                         AND files.size = candidate.source_size
                         AND files.mtime = candidate.source_mtime)
                  OR EXISTS (SELECT 1 FROM analysis_requests newer
                       WHERE newer.state IN ('ready', 'failed', 'cancelled')
                         AND newer.force_rebuild = 0
                         AND newer.file_id = candidate.file_id
                         AND newer.source_size = candidate.source_size
                         AND newer.source_mtime = candidate.source_mtime
                         AND newer.component = candidate.component
                         AND newer.pipeline_version = candidate.pipeline_version
                         AND newer.requested_generation = candidate.requested_generation
                         AND newer.target_node_id = candidate.target_node_id
                         AND (newer.updated_at_ms > candidate.updated_at_ms
                           OR (newer.updated_at_ms = candidate.updated_at_ms
                             AND newer.request_id > candidate.request_id))))
              ORDER BY candidate.updated_at_ms, candidate.request_id
              LIMIT MAX((SELECT COUNT(*) FROM analysis_requests
                          WHERE state IN ('ready', 'failed', 'cancelled')) - 8192, 0)"
            .to_owned(),
    )
    .await;
    assert!(
        details.iter().any(|detail| {
            detail.contains("analysis_requests_terminal_identity") && detail.contains("file_id=?")
        }),
        "terminal retention must probe newer generations by identity: {details:?}"
    );
}

fn job(file_id: i64, source_mtime: i64, created_at_ms: i64) -> NewClusterFragmentIndexJob {
    let source_sha256 = "a".repeat(64);
    let pipeline_sha256 = "b".repeat(64);
    NewClusterFragmentIndexJob {
        cache_key: cluster_fragment_index_key(
            file_id,
            100,
            source_mtime,
            &source_sha256,
            &pipeline_sha256,
        )
        .expect("valid key"),
        file_id,
        source_size: 100,
        source_mtime,
        source_sha256,
        pipeline_sha256,
        priority: "normal".to_owned(),
        trigger: "background".to_owned(),
        target_node_id: String::new(),
        not_before_ms: created_at_ms,
        created_at_ms,
    }
}

fn request(id: &str, force_rebuild: bool, created_at_ms: i64) -> NewAnalysisRequest {
    NewAnalysisRequest {
        request_id: id.to_owned(),
        file_id: 1,
        source_size: 100,
        source_mtime: 10,
        component: "fragment_index".to_owned(),
        pipeline_version: "test-pipeline".to_owned(),
        video_identity: String::new(),
        requested_generation: if force_rebuild {
            format!("generation-{id}")
        } else {
            "test-generation".to_owned()
        },
        priority: if force_rebuild { "forced" } else { "normal" }.to_owned(),
        trigger: "admin".to_owned(),
        force_rebuild,
        target_node_id: "node-a".to_owned(),
        not_before_ms: created_at_ms,
        created_at_ms,
    }
}

#[tokio::test]
async fn playback_viewers_share_exact_analysis_and_retire_urgency_independently() {
    use crate::store::background_jobs::{AnalysisViewerInterest, BackgroundJobStore, CancelWaiter};
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let analysis = store
        .enqueue_analysis_request(&request("viewer-analysis", false, 1_000))
        .await
        .expect("analysis");
    let viewer = |user_id: i64| AnalysisViewerInterest {
        analysis_request_id: analysis.request_id.clone(),
        requested_generation: analysis.requested_generation.clone(),
        pipeline_version: analysis.pipeline_version.clone(),
        video_identity: analysis.video_identity.clone(),
        target_node_id: analysis.target_node_id.clone(),
        principal: crate::playback_principal::PlaybackPrincipal::LocalUser { user_id },
        playback_id: "playback-one".to_owned(),
        now_ms: 1_001,
    };
    assert!(store
        .join_analysis_viewer(viewer(1))
        .await
        .expect("first viewer"));
    assert!(store
        .join_analysis_viewer(viewer(2))
        .await
        .expect("second viewer"));
    let joined = store
        .enqueue_analysis_request(&request("same-generation", false, 1_002))
        .await
        .expect("join analysis");
    assert_eq!(joined.request_id, analysis.request_id);
    let claimed = store
        .claim_analysis_request("node-a", 1_003, 31_003)
        .await
        .expect("claim")
        .expect("viewer analysis first");
    assert_eq!(claimed.request_id, analysis.request_id);
    assert_eq!(claimed.priority, "foreground");
    assert_eq!(claimed.attempts, 1);

    store
        .cancel_waiter(CancelWaiter {
            scope: "playback-analysis".to_owned(),
            request_id: viewer(1).consumer_id(),
            now_ms: 1_004,
        })
        .await
        .expect("cancel first");
    let first = store.analysis_requests(10).await.expect("requests");
    assert_eq!(first[0].priority, "foreground");
    store
        .cancel_waiter(CancelWaiter {
            scope: "playback-analysis".to_owned(),
            request_id: viewer(2).consumer_id(),
            now_ms: 1_005,
        })
        .await
        .expect("cancel second");
    let retired = store.analysis_requests(10).await.expect("requests");
    assert_eq!(retired[0].priority, "normal");
    assert_eq!(retired[0].attempts, 1);
    assert_eq!(retired[0].fence, claimed.fence);
}

#[tokio::test]
async fn source_io_keeps_second_slot_for_playback_analysis() {
    use crate::store::background_jobs::{AnalysisViewerInterest, BackgroundJobStore};
    let store = SqliteStore::open_in_memory().expect("store");
    // This unrooted fixture uses one maintenance reader under the generic
    // source_io fallback; the second slot is reserved for live demand.
    crate::store::SettingsStore::put_setting(
        &store,
        crate::store::keys::JOB_SOURCE_READERS_PER_ROOT,
        "1",
    )
    .await
    .expect("source readers per root");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO files (id, item_id, path, size, mtime)
                VALUES (3, 2, '/three.mkv', 100, 30)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("third file");
    let first = store
        .enqueue_analysis_request(&request("maintenance", false, 1_000))
        .await
        .expect("maintenance");
    let mut second_input = request("viewer", false, 1_001);
    second_input.file_id = 2;
    second_input.source_mtime = 20;
    let second = store
        .enqueue_analysis_request(&second_input)
        .await
        .expect("viewer request");
    let mut third_input = request("third", false, 1_002);
    third_input.file_id = 3;
    third_input.source_mtime = 30;
    let third = store
        .enqueue_analysis_request(&third_input)
        .await
        .expect("third request");
    let occupied = store
        .claim_analysis_request("node-a", 1_003, 31_003)
        .await
        .expect("first claim")
        .expect("maintenance claim");
    assert_eq!(occupied.request_id, first.request_id);
    assert!(store
        .claim_analysis_request("node-a", 1_004, 31_004)
        .await
        .expect("maintenance cannot borrow second slot")
        .is_none());
    let interest = |request: &AnalysisRequest, user_id| AnalysisViewerInterest {
        analysis_request_id: request.request_id.clone(),
        requested_generation: request.requested_generation.clone(),
        pipeline_version: request.pipeline_version.clone(),
        video_identity: request.video_identity.clone(),
        target_node_id: request.target_node_id.clone(),
        principal: crate::playback_principal::PlaybackPrincipal::LocalUser { user_id },
        playback_id: format!("viewer-{user_id}"),
        now_ms: 1_005,
    };
    assert!(store
        .join_analysis_viewer(interest(&second, 1))
        .await
        .expect("join second"));
    let admitted = store
        .claim_analysis_request("node-a", 1_006, 31_006)
        .await
        .expect("viewer claim")
        .expect("viewer gets second slot");
    assert_eq!(admitted.request_id, second.request_id);
    assert!(store
        .join_analysis_viewer(interest(&third, 2))
        .await
        .expect("join third"));
    assert!(store
        .claim_analysis_request("node-a", 1_007, 31_007)
        .await
        .expect("two-slot ceiling")
        .is_none());
}

/// A request that failed before it resolved to a worker job has no job
/// history to project. The list shows its own charged attempts instead: an
/// uncharged retry gives its attempt number back, so the last claim at each
/// number is the one that spent it. Waits are left out, and so is the row's
/// terminal `attempt_limit`.
#[tokio::test]
async fn analysis_history_shows_request_attempts_when_no_job_exists() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts,
                       not_before_ms, result_cache_key, created_at_ms, updated_at_ms)
                     VALUES ('jobless', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'failed', 21, 5, 0, NULL, 1, 10),
                            ('legacy', 1, 100, 10, 'fragment_index', 0,
                             'node-b', 'failed', 2, 2, 0, NULL, 2, 20)",
                [],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET last_error_code = 'attempt_limit'
                      WHERE request_id IN ('jobless', 'legacy')",
                [],
            )?;
            // Four uncharged waits, then the charged failure, per attempt.
            let mut epoch = 0_i64;
            let mut claim = |conn: &rusqlite::Connection,
                             request: &str,
                             attempt: i64,
                             code: &str|
             -> rusqlite::Result<()> {
                epoch += 1;
                conn.execute(
                    "INSERT INTO analysis_attempts
                          (request_id, attempt, claim_node_id, claim_epoch,
                           claim_expires_at_ms, phase, started_at_ms,
                           phase_updated_at_ms, terminal_code)
                         VALUES (?1, ?2, 'node-a', ?3, 0, 'retry_wait', ?3, ?3, ?4)",
                    params![request, attempt, epoch, code],
                )?;
                Ok(())
            };
            for attempt in 1..=5_i64 {
                for _ in 0..4 {
                    claim(conn, "jobless", attempt, "hevc_census_pending")?;
                }
                let charged = if attempt == 3 {
                    "hevc_census_source_unreadable"
                } else {
                    "hevc_census_interrupted"
                };
                claim(conn, "jobless", attempt, charged)?;
            }
            // A history the old sweep overwrote ends in attempt_limit.
            claim(conn, "legacy", 1, "source_unavailable")?;
            claim(conn, "legacy", 2, "attempt_limit")?;
            conn.execute(
                "UPDATE analysis_attempts SET phase = 'failed'
                  WHERE claim_epoch IN (SELECT MAX(claim_epoch) FROM analysis_attempts
                                         GROUP BY request_id)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("seed jobless requests");

    let page = store
        .analysis_history(
            &AnalysisHistoryQuery {
                limit: 10,
                cursor: None,
                filter: AnalysisHistoryFilter::All,
                search: String::new(),
                states: Vec::new(),
                now_ms: 0,
            },
            None,
        )
        .await
        .expect("history page");
    let codes = |request: &str| {
        let row = page
            .rows
            .iter()
            .find(|row| row.request_id == request)
            .expect("request row");
        assert!(row.job_id.is_empty());
        row.job_attempt_errors.clone()
    };
    assert_eq!(
        codes("jobless"),
        "hevc_census_interrupted,hevc_census_interrupted,hevc_census_source_unreadable,\
         hevc_census_interrupted,hevc_census_interrupted"
    );
    assert_eq!(codes("legacy"), "source_unavailable");
    assert!(
        page.rows.iter().all(|row| row.phase == "failed"),
        "a request's phase is its newest attempt's"
    );
}

#[tokio::test]
async fn analysis_history_is_canonical_paginated_and_classified() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let cache_key = cluster_fragment_index_key(1, 100, 10, &"a".repeat(64), &"b".repeat(64))
        .expect("valid cache key");
    let seeded_key = cache_key.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, target_node_id, state, fence, attempts, not_before_ms,
                       last_error_code, created_at_ms, updated_at_ms)
                     VALUES (?1, 1, 100, 10, ?2, ?3, 'node-a', 'failed', 1, 1, 0,
                             'source_unavailable', 10, 20)",
                params![seeded_key, "a".repeat(64), "b".repeat(64)],
            )?;
            conn.execute(
                "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts,
                       not_before_ms, result_cache_key, created_at_ms, updated_at_ms)
                     VALUES ('old-generation', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'ready', 1, 1, 0, ?1, 1, 10),
                            ('new-generation', 1, 100, 10, 'fragment_index', 1,
                             'node-a', 'submitted', 1, 1, 0, ?1, 2, 20),
                            ('unsupported', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'failed', 1, 1, 0, NULL, 3, 30),
                            ('deleted', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'cancelled', 1, 1, 0, NULL, 4, 40),
                            ('superseded', 1, 100, 10, 'fragment_index', 0,
                             'node-a', 'cancelled', 1, 1, 0, NULL, 5, 50),
                            ('missing-ready', 999, 100, 10, 'fragment_index', 0,
                             'node-a', 'ready', 1, 1, 0, NULL, 6, 60)",
                params![seeded_key],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET last_error_code = 'unsupported'
                      WHERE request_id = 'unsupported'",
                [],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET last_error_code = 'source_deleted'
                      WHERE request_id = 'deleted'",
                [],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET last_error_code = 'source_superseded'
                      WHERE request_id = 'superseded'",
                [],
            )?;
            for index in 0..25_i64 {
                conn.execute(
                    "INSERT INTO analysis_requests
                          (request_id, file_id, source_size, source_mtime, component,
                           force_rebuild, target_node_id, state, fence, attempts,
                           not_before_ms, created_at_ms, updated_at_ms)
                         VALUES (?1, 1, 100, 10, 'fragment_index', 0, ?3,
                                 'ready', 1, 1, 0, ?2, ?2)",
                    // A target each: one group past 20 terminal requests
                    // would be trimmed, and this test is about paging.
                    params![
                        format!("ready-{index:02}"),
                        100 + index,
                        format!("node-r{index:02}")
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .expect("seed analysis history");

    let mut cursor = None;
    let mut rows = Vec::new();
    loop {
        let page = store
            .analysis_history(
                &AnalysisHistoryQuery {
                    limit: 10,
                    cursor,
                    filter: AnalysisHistoryFilter::All,
                    search: String::new(),
                    states: Vec::new(),
                    now_ms: 0,
                },
                None,
            )
            .await
            .expect("history page");
        assert_eq!(page.filtered_total, 31);
        rows.extend(page.rows);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(rows.len(), 31);
    let keys = rows.iter().map(|row| &row.row_key).collect::<HashSet<_>>();
    assert_eq!(keys.len(), rows.len(), "keyset pages must not overlap");
    let old = rows
        .iter()
        .find(|row| row.request_id == "old-generation")
        .expect("old generation");
    let new = rows
        .iter()
        .find(|row| row.request_id == "new-generation")
        .expect("new generation");
    assert!(old.job_id.is_empty(), "mutable job leaked into old history");
    assert_eq!(old.state, "ready");
    assert_eq!(new.job_id, cache_key);
    assert_eq!(new.state, "failed");
    assert_eq!(new.action, "retry");
    assert_eq!(old.action, "rebuild");
    assert_eq!(
        rows.iter()
            .find(|row| row.request_id == "superseded")
            .expect("superseded request")
            .action,
        "analyze_current"
    );
    assert_eq!(
        rows.iter()
            .find(|row| row.request_id == "missing-ready")
            .expect("deleted ready file")
            .action,
        "none"
    );

    let expected = store
        .analysis_history(
            &AnalysisHistoryQuery {
                limit: 10,
                cursor: None,
                filter: AnalysisHistoryFilter::Expected,
                search: String::new(),
                states: Vec::new(),
                now_ms: 0,
            },
            None,
        )
        .await
        .expect("expected outcomes");
    assert_eq!(expected.filtered_total, 3);
    assert!(expected
        .rows
        .iter()
        .all(|row| matches!(row.disposition.as_str(), "expected" | "unsupported")));

    let stale = store
        .analysis_history(
            &AnalysisHistoryQuery {
                limit: 10,
                cursor: None,
                filter: AnalysisHistoryFilter::All,
                search: String::new(),
                states: vec!["stale".to_owned()],
                now_ms: 1_000,
            },
            None,
        )
        .await
        .expect("stale durable state");
    assert_eq!(stale.filtered_total, 1);
    assert_eq!(stale.rows[0].request_id, "superseded");

    let summary = store.analysis_status_summary(None).await.expect("summary");
    assert_eq!(summary.total, 31);
    assert_eq!(summary.attention, 1);
    assert_eq!(summary.expected, 3);
    assert_eq!(summary.ready, 27);
    assert_eq!(summary.latest_error_code, "source_unavailable");

    let past_end = store
        .analysis_history(
            &AnalysisHistoryQuery {
                limit: 10,
                cursor: Some(AnalysisHistoryCursor {
                    sort_rank: 6,
                    updated_at_ms: 0,
                    row_key: "past-the-retained-tail".to_owned(),
                }),
                filter: AnalysisHistoryFilter::All,
                search: String::new(),
                states: Vec::new(),
                now_ms: 0,
            },
            None,
        )
        .await
        .expect("valid cursor past retained tail");
    assert!(past_end.rows.is_empty());
    assert_eq!(past_end.filtered_total, 31);
}

#[tokio::test]
async fn operator_requests_are_durable_coalesced_and_lease_fenced() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let first = store
        .enqueue_analysis_request(&request("request-1", false, 10))
        .await
        .expect("enqueue request");
    assert_eq!(first.request_id, "request-1");
    let joined = store
        .enqueue_analysis_request(&request("request-2", false, 11))
        .await
        .expect("join active request");
    assert_eq!(joined.request_id, first.request_id);

    assert!(store
        .claim_analysis_request("node-b", 20, 1_020)
        .await
        .expect("wrong-node claim")
        .is_none());
    let claimed = store
        .claim_analysis_request("node-a", 20, 1_020)
        .await
        .expect("claim")
        .expect("request claim");
    assert_eq!(claimed.state, "running");
    assert_eq!(claimed.fence, 1);
    assert!(!store
        .renew_analysis_request(&claimed.request_id, "node-a", 0, 21, 1_021)
        .await
        .expect("stale renewal"));
    assert!(store
        .renew_analysis_request(&claimed.request_id, "node-a", 1, 21, 1_021)
        .await
        .expect("current renewal"));
    assert!(store
        .fail_analysis_request(&claimed.request_id, "node-a", 1, "source_unavailable", 22)
        .await
        .expect("fail current claim"));
    let rows = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(rows[0].state, "failed");
    assert_eq!(rows[0].last_error_code, "source_unavailable");

    let successor = store
        .enqueue_analysis_request(&request("request-3", true, 23))
        .await
        .expect("enqueue terminal successor");
    assert_eq!(successor.request_id, "request-3");
    assert!(successor.force_rebuild);
    let labels = store.analysis_file_labels(10).await.expect("file labels");
    assert_eq!(labels[0].title, "one");
}

#[tokio::test]
async fn submitted_request_follows_its_fenced_index_job_to_ready() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("request-1", false, 10))
        .await
        .expect("enqueue request");
    let claimed = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim")
        .expect("request claim");
    let mut job = job(1, 10, 11);
    job.target_node_id = claimed.target_node_id.clone();
    job.priority = claimed.priority.clone();
    job.trigger = claimed.trigger.clone();
    assert!(store
        .submit_fragment_index_analysis(&claimed, &job, 12)
        .await
        .expect("submit request and job atomically"));
    let cache_key = job.cache_key.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     SELECT cache_key, file_id, source_size, source_mtime, source_sha256,
                            pipeline_sha256, ?2, 10, 'node-a', 13
                       FROM cluster_fragment_index_jobs WHERE cache_key = ?1",
                params![cache_key, "c".repeat(64)],
            )?;
            conn.execute(
                "UPDATE cluster_fragment_index_jobs SET state = 'ready', updated_at_ms = 13
                      WHERE cache_key = ?1",
                params![cache_key],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_locations
                      (cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms)
                     VALUES (?1, 'node-a', 10, 13, 13)",
                params![cache_key],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_heads
                      (logical_cache_key, generation_cache_key, request_id, updated_at_ms)
                     VALUES (?1, ?1, 'request-1', 13)",
                params![cache_key],
            )?;
            Ok(())
        })
        .await
        .expect("publish fixture");
    assert_eq!(
        store
            .settle_analysis_requests(14)
            .await
            .expect("settle requests"),
        1
    );
    let settled = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(settled[0].state, "ready");
    assert_eq!(settled[0].result_cache_key, job.cache_key);
}

#[tokio::test]
async fn forced_successor_keeps_the_published_artifact_serving() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let job = job(1, 10, 10);
    let seeded = job.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 2, 2, 0, 10, 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, target_node_id, state, fence, attempts,
                       not_before_ms, last_error_code, index_diagnostic_json,
                       created_at_ms, updated_at_ms)
                     VALUES ('malformed-diagnostic-decoy', ?1, ?2, ?3, ?4, ?5, 'node-c',
                             'failed', 4, 5, 9223372036854775807, 'attempt_limit',
                             '{not-json', 1, 50)",
                params![
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                    "c".repeat(64),
                ],
            )?;
            Ok(())
        })
        .await
        .expect("seed ready generation");

    let mut successor = job.clone();
    successor.created_at_ms = 20;
    successor.not_before_ms = 20;
    store
        .enqueue_analysis_request(&request("forced-request", true, 20))
        .await
        .expect("enqueue forced request");
    let claimed = store
        .claim_analysis_request("node-a", 20, 1_020)
        .await
        .expect("claim forced request")
        .expect("forced request claim");
    successor.cache_key = cluster_fragment_index_generation_key(
        successor.file_id,
        successor.source_size,
        successor.source_mtime,
        &successor.source_sha256,
        &successor.pipeline_sha256,
        &claimed.requested_generation,
    )
    .expect("forced generation key");
    successor.target_node_id = claimed.target_node_id.clone();
    successor.priority = claimed.priority.clone();
    successor.trigger = claimed.trigger.clone();
    assert!(store
        .submit_fragment_index_analysis(&claimed, &successor, 21)
        .await
        .expect("force successor"));
    assert!(store
        .cluster_fragment_index_artifact(&job.cache_key)
        .await
        .expect("read serving artifact")
        .is_some());
    let reopened = store
        .cluster_fragment_index_job(&successor.cache_key, &successor.target_node_id)
        .await
        .expect("read reopened job")
        .expect("job");
    assert_eq!(reopened.state, "queued");
    assert_eq!(reopened.attempts, 0);
}

#[tokio::test]
async fn stale_request_owner_cannot_create_or_reopen_a_worker_job() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("request-1", true, 10))
        .await
        .expect("enqueue request");
    let stale = store
        .claim_analysis_request("node-a", 10, 20)
        .await
        .expect("first claim")
        .expect("first owner");
    let current = store
        .claim_analysis_request("node-a", 20, 1_020)
        .await
        .expect("replacement claim")
        .map(|_| panic!("expired lease must enter retry wait"));
    assert!(current.is_none());
    let retry_at = 20 + analysis_backoff_ms("request-1", 1, 5_000, 300_000);
    let current = store
        .claim_analysis_request("node-a", retry_at, retry_at + 1_000)
        .await
        .expect("replacement claim after retry wait")
        .expect("replacement owner");
    assert!(current.fence > stale.fence);

    let mut job = job(1, 10, 21);
    job.target_node_id = stale.target_node_id.clone();
    job.priority = stale.priority.clone();
    job.trigger = stale.trigger.clone();
    job.cache_key = cluster_fragment_index_generation_key(
        job.file_id,
        job.source_size,
        job.source_mtime,
        &job.source_sha256,
        &job.pipeline_sha256,
        &stale.requested_generation,
    )
    .expect("forced stale generation key");
    assert!(!store
        .submit_fragment_index_analysis(&stale, &job, 21)
        .await
        .expect("stale handoff is a fenced no-op"));
    assert!(store
        .cluster_fragment_index_job(&job.cache_key, &job.target_node_id)
        .await
        .expect("read worker job")
        .is_none());
    let requests = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(requests[0].state, "running");
    assert_eq!(requests[0].fence, current.fence);
}

#[tokio::test]
async fn foreground_retry_yields_without_spending_an_attempt() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("request-1", false, 10))
        .await
        .expect("enqueue request");
    let claimed = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim")
        .expect("request claim");
    assert_eq!(claimed.attempts, 1);
    assert!(store
        .retry_analysis_request(&claimed, "foreground_preempted", 11, 21, false,)
        .await
        .expect("yield request"));
    let retried = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(retried[0].state, "queued");
    assert_eq!(retried[0].attempts, 0);
    assert_eq!(retried[0].not_before_ms, 21);
    assert_eq!(retried[0].last_error_code, "foreground_preempted");
    assert!(store
        .claim_analysis_request("node-a", 20, 1_020)
        .await
        .expect("early claim")
        .is_none());
}

#[tokio::test]
async fn source_replacement_cancels_old_generation_and_admits_new_generation() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("old-source", false, 10))
        .await
        .expect("enqueue old source");
    let old_claim = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim old source")
        .expect("old source claim");
    assert!(store
        .record_analysis_request_phase(&old_claim, "hashing", None, 11)
        .await
        .expect("record old source phase"));
    store
        .with_conn(|conn| {
            conn.execute("UPDATE files SET size = 200, mtime = 30 WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .expect("replace source generation");
    let mut replacement = request("new-source", false, 30);
    replacement.source_size = 200;
    replacement.source_mtime = 30;
    let admitted = store
        .enqueue_analysis_request(&replacement)
        .await
        .expect("enqueue new source");
    assert_eq!(admitted.request_id, "new-source");
    let requests = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(requests.len(), 2);
    let old = requests
        .iter()
        .find(|row| row.request_id == "old-source")
        .expect("old generation");
    assert_eq!(old.state, "cancelled");
    assert_eq!(old.last_error_code, "source_superseded");
    let attempts = store
        .analysis_attempts("old-source", 10)
        .await
        .expect("old source attempts");
    assert_eq!(attempts[0].phase, "stale");
    assert_eq!(attempts[0].terminal_code, "source_superseded");
}

#[tokio::test]
async fn source_deletion_terminalizes_the_live_attempt_before_cascade() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("deleted-source", false, 10))
        .await
        .expect("enqueue source");
    let claim = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim source")
        .expect("source claim");
    assert!(store
        .record_analysis_request_phase(&claim, "hashing", None, 11)
        .await
        .expect("record source phase"));
    store
        .with_conn(|conn| {
            conn.execute("DELETE FROM files WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .expect("delete source");
    let request = store
        .analysis_request("deleted-source")
        .await
        .expect("read request")
        .expect("retained request");
    assert_eq!(request.state, "cancelled");
    assert_eq!(request.last_error_code, "source_deleted");
    let attempts = store
        .analysis_attempts("deleted-source", 10)
        .await
        .expect("deleted source attempts");
    assert_eq!(attempts[0].phase, "canceled");
    assert_eq!(attempts[0].terminal_code, "source_deleted");
}

#[tokio::test]
async fn scanner_generation_change_does_not_reuse_old_source_identity() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let ready = job(1, 10, 10);
    let seeded = ready.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 1, 1, 0, 10, 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                    "c".repeat(64),
                ],
            )?;
            conn.execute("UPDATE files SET mtime = 30 WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .expect("seed ready artifact and replace scanner generation");

    let mut replacement = request("replacement", false, 30);
    replacement.source_mtime = 30;
    store
        .enqueue_analysis_request(&replacement)
        .await
        .expect("enqueue replacement generation");
    let claimed = store
        .claim_analysis_request("node-a", 30, 1_030)
        .await
        .expect("claim replacement")
        .expect("replacement claim");
    let mut replacement_job = ready.clone();
    replacement_job.source_mtime = 30;
    replacement_job.cache_key = cluster_fragment_index_key(
        replacement_job.file_id,
        replacement_job.source_size,
        replacement_job.source_mtime,
        &replacement_job.source_sha256,
        &replacement_job.pipeline_sha256,
    )
    .expect("replacement source identity");
    replacement_job.target_node_id = claimed.target_node_id.clone();
    replacement_job.priority = claimed.priority.clone();
    replacement_job.trigger = claimed.trigger.clone();
    replacement_job.created_at_ms = 31;
    replacement_job.not_before_ms = 31;
    assert!(store
        .submit_fragment_index_analysis(&claimed, &replacement_job, 31)
        .await
        .expect("submit replacement source identity"));
    assert_eq!(
        store
            .settle_analysis_requests(32)
            .await
            .expect("settle replacement"),
        0
    );
    let requests = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(requests[0].state, "submitted");
    assert!(store
        .cluster_fragment_index_artifact(&ready.cache_key)
        .await
        .expect("read artifact")
        .is_some());
}

#[tokio::test]
async fn byte_identical_files_queue_independent_structural_work() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let old = job(1, 10, 1);
    let seeded = old.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'cancelled', 1, 3, 0, 1, 1)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 1)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                    "c".repeat(64),
                ],
            )?;
            Ok(())
        })
        .await
        .expect("seed cancelled generation");
    let mut replacement = request("rebind", false, 30_000_001);
    replacement.file_id = 2;
    replacement.source_mtime = 20;
    store
        .enqueue_analysis_request(&replacement)
        .await
        .expect("enqueue surviving file");
    let claimed = store
        .claim_analysis_request("node-a", 30_000_001, 30_001_001)
        .await
        .expect("claim surviving file")
        .expect("surviving claim");
    let mut rebound = old.clone();
    rebound.file_id = 2;
    rebound.source_mtime = 20;
    rebound.cache_key = cluster_fragment_index_key(
        rebound.file_id,
        rebound.source_size,
        rebound.source_mtime,
        &rebound.source_sha256,
        &rebound.pipeline_sha256,
    )
    .expect("independent file identity");
    rebound.target_node_id = claimed.target_node_id.clone();
    rebound.priority = claimed.priority.clone();
    rebound.trigger = claimed.trigger.clone();
    rebound.created_at_ms = 30_000_002;
    rebound.not_before_ms = 30_000_002;
    assert!(store
        .submit_fragment_index_analysis(&claimed, &rebound, 30_000_002)
        .await
        .expect("rebind cancelled content"));
    let job = store
        .cluster_fragment_index_job(&rebound.cache_key, &rebound.target_node_id)
        .await
        .expect("read rebound job")
        .expect("rebound job");
    assert_eq!(job.state, "queued");
    assert_eq!(job.file_id, 2);
    assert_eq!(job.created_at_ms, 30_000_002);
    assert!(store
        .cluster_fragment_index_artifact(&old.cache_key)
        .await
        .expect("read retained artifact")
        .is_some());
}

#[tokio::test]
async fn charged_retries_exhaust_to_a_terminal_attempt_limit() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .put_setting(crate::store::keys::ANALYSIS_MAX_ATTEMPTS, "2")
        .await
        .expect("configure attempt budget");
    store
        .enqueue_analysis_request(&request("attempts", false, 10))
        .await
        .expect("enqueue request");
    let mut now = 10;
    for expected_attempt in 1..=2 {
        let claimed = store
            .claim_analysis_request("node-a", now, now + 1_000)
            .await
            .expect("claim retry")
            .expect("retry claim");
        assert_eq!(claimed.attempts, expected_attempt);
        assert!(store
            .retry_analysis_request(
                &claimed,
                "source_attestation_failed",
                now + 1,
                now + 2,
                true,
            )
            .await
            .expect("queue charged retry"));
        // A failed reader can outlive its request transition. Its shared
        // source reservation remains until the original 1,000 ms lease
        // expires, so the retry must use a later physical-admission clock.
        now += 1_001;
    }
    assert!(store
        .claim_analysis_request("node-a", now, now + 1_000)
        .await
        .expect("settle attempt limit")
        .is_none());
    let requests = store.analysis_requests(10).await.expect("list requests");
    assert_eq!(requests[0].state, "failed");
    assert_eq!(requests[0].attempts, 2);
    assert_eq!(requests[0].last_error_code, "attempt_limit");
    // The sweep fails the last claim without overwriting the cause it was
    // charged with: the history still says what spent each attempt.
    let history = store
        .analysis_attempts("attempts", 10)
        .await
        .expect("attempt history");
    assert_eq!(
        history
            .iter()
            .map(|attempt| (attempt.attempt, attempt.terminal_code.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (2, "source_attestation_failed"),
            (1, "source_attestation_failed")
        ]
    );
    assert_eq!(history[0].phase, "failed");
}

#[tokio::test]
async fn one_file_holds_one_request_per_copy_video_identity() {
    // The shape M5.2 exists for. A file has one to three copy-video
    // identities; before this, the first request became the dedup
    // tombstone for all of them, so a Dolby Vision title got its stripped
    // identity and never its converting one.
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let mut stripped = request("identity-stripped", false, 10);
    stripped.video_identity = "identity-a".to_owned();
    stripped.requested_generation = "generation-a".to_owned();
    let mut converting = request("identity-converting", false, 11);
    converting.video_identity = "identity-b".to_owned();
    converting.requested_generation = "generation-b".to_owned();

    assert_eq!(
        store
            .enqueue_analysis_request(&stripped)
            .await
            .expect("enqueue the stripped identity")
            .request_id,
        "identity-stripped"
    );
    assert_eq!(
        store
            .enqueue_analysis_request(&converting)
            .await
            .expect("enqueue the converting identity")
            .request_id,
        "identity-converting",
        "a second identity of the same file must not dedup against the first"
    );
    let live = store.analysis_requests(10).await.expect("requests");
    assert_eq!(live.len(), 2);
    let mut identities = live
        .iter()
        .map(|request| request.video_identity.as_str())
        .collect::<Vec<_>>();
    identities.sort_unstable();
    assert_eq!(identities, vec!["identity-a", "identity-b"]);

    // The identity survives the round trip, which is what lets the
    // resolver build the one that was asked for rather than the one that
    // happens to be missing first.
    let read = store
        .analysis_request("identity-converting")
        .await
        .expect("read back")
        .expect("the converting request");
    assert_eq!(read.video_identity, "identity-b");
}

#[tokio::test]
async fn forcing_one_identity_leaves_its_siblings_alone() {
    // The reason the identity had to be a column. The forced-successor
    // cancellation scopes on file, component and pipeline version; without
    // the identity it cancels every sibling, and `cancelled` is terminal,
    // so their generations are refused for good and the file never gets
    // its other indexes.
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    for (id, identity, generation) in [
        ("bg-a", "identity-a", "generation-a"),
        ("bg-b", "identity-b", "generation-b"),
    ] {
        let mut background = request(id, false, 10);
        background.video_identity = identity.to_owned();
        background.requested_generation = generation.to_owned();
        store
            .enqueue_analysis_request(&background)
            .await
            .unwrap_or_else(|error| panic!("enqueue {id}: {error}"));
    }

    let mut forced = request("forced-a", true, 20);
    forced.video_identity = "identity-a".to_owned();
    store
        .enqueue_analysis_request(&forced)
        .await
        .expect("force the first identity");

    let by_id = store
        .analysis_requests(10)
        .await
        .expect("requests")
        .into_iter()
        .map(|request| (request.request_id.clone(), request))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        by_id["bg-a"].state, "cancelled",
        "the forced identity's own background request is superseded"
    );
    assert_eq!(
        by_id["bg-b"].state, "queued",
        "a sibling identity must survive a force aimed at another one"
    );
    assert!(
        by_id["bg-b"].last_error_code.is_empty(),
        "{:?}",
        by_id["bg-b"]
    );
}

#[tokio::test]
async fn an_unidentified_force_still_supersedes_everything_it_used_to() {
    // Every row written before the column, and every `skip_markers` row,
    // carries an empty identity and means "whichever is next". A force
    // with no identity must keep superseding all of them, or the upgrade
    // changes the meaning of requests already in flight.
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("legacy", false, 10))
        .await
        .expect("enqueue a pre-column background request");
    store
        .enqueue_analysis_request(&request("forced-legacy", true, 20))
        .await
        .expect("force with no identity");
    let by_id = store
        .analysis_requests(10)
        .await
        .expect("requests")
        .into_iter()
        .map(|request| (request.request_id.clone(), request))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(by_id["legacy"].state, "cancelled");
    assert_eq!(by_id["legacy"].video_identity, "");
    assert_eq!(by_id["forced-legacy"].state, "queued");
}

/// The other half of the same clause: a force with no identity displaces an
/// ordinary blank request, and does not displace another blank force.
///
/// Without the second half, two clicks on Force rebuild are two admitted
/// requests for the same generation — neither cancels the other, both spend
/// a slot of the active budget, and both run a whole-file index build.
#[tokio::test]
async fn two_unidentified_forces_do_not_both_win() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("first-force", true, 10))
        .await
        .expect("the first force is admitted");
    let second = store
        .enqueue_analysis_request(&request("second-force", true, 20))
        .await
        .expect("a second click is answered, not refused");
    assert_eq!(
        second.request_id, "first-force",
        "the second click is handed the force already in flight",
    );
    let states = store
        .analysis_requests(10)
        .await
        .expect("requests")
        .into_iter()
        .map(|request| (request.request_id.clone(), request.state.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(states["first-force"], "queued");
    assert!(
        !states.contains_key("second-force"),
        "a second row would spend the budget twice and cancel nothing: {states:?}",
    );
}

/// The in-flight half is all of it. A blank force that finished is not a
/// second click; it is the rebuild the operator already got, and the next
/// one must be admitted. Holding `ready` here refused every later Force
/// rebuild of the file with `analysis_generation_conflict`, because the
/// fresh generation of a force can neither join the finished row nor pass it.
#[tokio::test]
async fn a_finished_unidentified_force_leaves_room_for_the_next() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("first-force", true, 10))
        .await
        .expect("the first force is admitted");
    let claimed = store
        .claim_analysis_request("node-a", 11, 1_011)
        .await
        .expect("claim")
        .expect("the queued force");
    assert_eq!(claimed.request_id, "first-force");
    assert!(store
        .complete_analysis_request(&claimed, "first-result", 12)
        .await
        .expect("settle the first force"));

    let second = store
        .enqueue_analysis_request(&request("second-force", true, 20))
        .await
        .expect("a rebuild after the first finished is admitted");
    assert_eq!(second.request_id, "second-force");
    assert_eq!(second.state, "queued");
    let states = store
        .analysis_requests(10)
        .await
        .expect("requests")
        .into_iter()
        .map(|request| (request.request_id.clone(), request.state.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(states["first-force"], "ready", "history stays as it was");
}

/// A finished blank force remains in history for the full retention window.
/// Keeping that history does not prevent a subsequent explicit rebuild.
#[tokio::test]
async fn a_finished_force_outlives_the_history_sweep_without_blocking_a_new_rebuild() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("first-force", true, 10))
        .await
        .expect("the first force is admitted");
    store
        .with_conn(|conn| {
            conn.execute(
                "UPDATE analysis_requests SET state = 'ready', updated_at_ms = 100
                  WHERE request_id = 'first-force'",
                [],
            )?;
            // Another source finishes a minute later: its transition sweeps
            // the whole (short) table.
            conn.execute(
                "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts,
                       not_before_ms, created_at_ms, updated_at_ms)
                     VALUES ('other-source', 2, 100, 20, 'fragment_index', 0,
                             'node-a', 'queued', 0, 0, 100, 100, 100)",
                [],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET state = 'failed', updated_at_ms = 60100
                  WHERE request_id = 'other-source'",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("finish the force, then another request");
    let second = store
        .enqueue_analysis_request(&request("second-force", true, 60_200))
        .await;
    let states = store
        .analysis_requests(10)
        .await
        .expect("requests")
        .into_iter()
        .map(|request| (request.request_id.clone(), request.state.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        states.get("first-force").map(String::as_str),
        Some("ready"),
        "the sweep deleted a forced rebuild younger than 30 days: {states:?}",
    );
    assert_eq!(second.expect("admitted rebuild").state, "queued");
    assert_eq!(states["second-force"], "queued");
}

#[tokio::test]
async fn a_terminal_generation_blocks_its_own_reuse_and_only_its_own() {
    // The fleet shape this pins: 1,939 rows sat `attempt_limit` after a
    // queue fault, and nothing could re-request those files, because
    // `enqueue_analysis_request` refuses a generation that already exists
    // in *any* state — terminal included. Moving the generation
    // fingerprint is the only way to reopen them without editing history,
    // and this is the assertion that says so.
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .put_setting(crate::store::keys::ANALYSIS_MAX_ATTEMPTS, "1")
        .await
        .expect("configure attempt budget");
    store
        .enqueue_analysis_request(&request("stranded", false, 10))
        .await
        .expect("enqueue original");
    let claimed = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim")
        .expect("a queued request");
    assert!(store
        .retry_analysis_request(&claimed, "source_attestation_failed", 11, 12, true)
        .await
        .expect("charge the only attempt"));
    assert!(store
        .claim_analysis_request("node-a", 20, 1_020)
        .await
        .expect("settle attempt limit")
        .is_none());
    assert_eq!(
        store.analysis_requests(10).await.expect("requests")[0].last_error_code,
        "attempt_limit"
    );

    // Same generation: refused, however long ago it died. The refusal is
    // returning the tombstone itself rather than a new row.
    let mut same = request("stranded-again", false, 30);
    assert_eq!(same.requested_generation, "test-generation");
    let refused = store
        .enqueue_analysis_request(&same)
        .await
        .expect("enqueue under the dead generation");
    assert_eq!(
        refused.request_id, "stranded",
        "a terminal row blocks its own generation, which is what stranded the fleet"
    );
    assert_eq!(refused.state, "failed");

    // A new regime token is a new generation, and the file is requestable
    // again without a single row being deleted or edited.
    same.request_id = "stranded-reopened".to_owned();
    same.requested_generation = "test-generation/sampled-v1".to_owned();
    let reopened = store
        .enqueue_analysis_request(&same)
        .await
        .expect("enqueue under the new generation");
    assert_eq!(reopened.request_id, "stranded-reopened");
    assert_eq!(reopened.state, "queued");
    assert_eq!(
        store.analysis_requests(10).await.expect("requests").len(),
        2,
        "the tombstone stays as history beside its successor"
    );
}

#[tokio::test]
async fn terminal_analysis_history_is_age_and_generation_bounded() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            for generation in 0_i64..25 {
                conn.execute(
                    "INSERT INTO analysis_requests
                          (request_id, file_id, source_size, source_mtime, component,
                           force_rebuild, target_node_id, state, fence, attempts,
                           not_before_ms, created_at_ms, updated_at_ms)
                         VALUES (?1, 1, 100, 10, 'fragment_index', 0, 'node-a',
                                 'ready', 0, 1, 0, ?2, ?2)",
                    params![format!("history-{generation:02}"), generation],
                )?;
            }
            Ok(())
        })
        .await
        .expect("seed history");
    // Each terminal insert trims its (file, component, target) to the 20
    // newest: the five oldest generations went as the history grew.
    assert_eq!(
        store.analysis_requests(100).await.expect("history").len(),
        20
    );
    // A terminal transition 30 days after the newest generation sweeps the
    // superseded 19; the newest generation is current and stays.
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts,
                       not_before_ms, created_at_ms, updated_at_ms)
                     VALUES ('later', 1, 100, 10, 'skip_markers', 0, 'node-a',
                             'queued', 0, 0, 0, 30, 30)",
                [],
            )?;
            conn.execute(
                "UPDATE analysis_requests SET state = 'ready', updated_at_ms = ?1
                  WHERE request_id = 'later'",
                [30 * 24 * 60 * 60 * 1_000 + 25_i64],
            )?;
            Ok(())
        })
        .await
        .expect("later transition");
    let remaining = store.analysis_requests(100).await.expect("history");
    let mut ids = remaining
        .iter()
        .map(|request| request.request_id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, ["history-24", "later"]);
}

#[tokio::test]
async fn terminal_analysis_history_is_swept_a_window_per_transition() {
    // The history bound is an amortized sweep (analysis_history_sweep.sql):
    // each terminal transition examines the next 64 requests in request_id
    // order and deletes that window's superseded or stale entries, with no
    // 8192-row floor, for candidates older than 30 days by the firing
    // transition's clock. The first window after the empty cursor is the firing
    // request itself (never deleted) and terminal-00000..terminal-00062.
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            let transaction = conn.unchecked_transaction()?;
            {
                let mut insert = transaction.prepare(
                    "INSERT INTO analysis_requests
                          (request_id, file_id, source_size, source_mtime, component,
                           force_rebuild, target_node_id, state, fence, attempts,
                           not_before_ms, created_at_ms, updated_at_ms)
                         VALUES (?1, 1, 100, ?2, 'fragment_index', 0, ?3,
                                 'failed', 0, 1, 0, ?2, ?2)",
                )?;
                // A target each, so no group passes the 20-generation trim
                // and only the window sweep deletes.
                for generation in 0_i64..200 {
                    insert.execute(params![
                        format!("terminal-{generation:05}"),
                        generation,
                        format!("node-{generation:05}")
                    ])?;
                }
            }
            transaction.execute(
                "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       force_rebuild, target_node_id, state, fence, attempts,
                       not_before_ms, created_at_ms, updated_at_ms)
                     VALUES ('cap-trigger', 2, 100, 20, 'fragment_index', 0,
                             'node-a', 'queued', 0, 0, 9000, 9000, 9000)",
                [],
            )?;
            // Thirty days and 9 s after the history: all of it is past the
            // sweep's age gate.
            transaction.execute(
                "UPDATE analysis_requests SET state = 'failed', updated_at_ms = 2592009000
                      WHERE request_id = 'cap-trigger'",
                [],
            )?;
            transaction.commit()?;
            Ok(())
        })
        .await
        .expect("exercise terminal history sweep");
    let (count, current_kept, cursor) = store
        .with_read(|conn| {
            Ok((
                conn.query_row(
                    "SELECT COUNT(*) FROM analysis_requests
                          WHERE state IN ('ready', 'failed', 'cancelled')",
                    [],
                    |row| row.get::<_, i64>(0),
                )?,
                conn.query_row(
                    "SELECT COUNT(*) FROM analysis_requests
                          WHERE request_id IN ('cap-trigger', 'terminal-00010')",
                    [],
                    |row| row.get::<_, i64>(0),
                )?,
                conn.query_row(
                    "SELECT after_request_id FROM analysis_history_sweep WHERE id = 1",
                    [],
                    |row| row.get::<_, String>(0),
                )?,
            ))
        })
        .await
        .expect("read terminal history");
    // 62 of the window's 63 older rows describe a source file that no longer
    // matches (mtime != 10) and go; terminal-00010 still matches its file and
    // is the newest of its group.
    assert_eq!(count, 201 - 62);
    assert_eq!(current_kept, 2);
    assert_eq!(cursor, "terminal-00062");
}

#[tokio::test]
async fn duplicate_content_rebinds_a_cancelled_job_to_a_surviving_file() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let original = job(1, 10, 10);
    assert!(store
        .enqueue_cluster_fragment_index(&original)
        .await
        .expect("enqueue original"));
    store
        .with_conn(|conn| {
            conn.execute("DELETE FROM files WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .expect("delete original");

    let replacement = job(2, 20, 20);
    assert!(store
        .enqueue_cluster_fragment_index(&replacement)
        .await
        .expect("rebind replacement"));
    let claimed = store
        .fixture_claim_cluster_fragment_index("node-b", &[], 20, 1_020)
        .await
        .expect("claim")
        .expect("replacement claim");
    assert_eq!(claimed.file_id, 2);
    assert_eq!(claimed.source_mtime, 20);
    assert_eq!(claimed.source_sha256, replacement.source_sha256);
}

#[tokio::test]
async fn byte_identical_replacement_publishes_an_independent_artifact() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let original = job(1, 10, 10);
    let original_key = original.cache_key.clone();
    let seeded = original.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 1, 1, 0, 10, 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 10)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                    "e".repeat(64),
                ],
            )?;
            conn.execute("DELETE FROM files WHERE id = 1", [])?;
            Ok(())
        })
        .await
        .expect("publish then delete original");

    let replacement = job(2, 20, 20);
    assert!(store
        .enqueue_cluster_fragment_index(&replacement)
        .await
        .expect("enqueue replacement"));
    let claimed = store
        .fixture_claim_cluster_fragment_index("node-b", &[], 20, 1_020)
        .await
        .expect("claim")
        .expect("replacement claim");
    assert_eq!(claimed.file_id, 2);

    let rebuilt = ClusterFragmentIndexArtifact {
        cache_key: replacement.cache_key.clone(),
        file_id: 2,
        source_size: 100,
        source_mtime: 20,
        source_sha256: replacement.source_sha256,
        pipeline_sha256: replacement.pipeline_sha256,
        blob_sha256: "e".repeat(64),
        bytes: 10,
        built_by_node_id: "node-b".to_owned(),
        built_at_ms: 21,
    };
    let location = ClusterFragmentIndexLocation {
        cache_key: replacement.cache_key.clone(),
        node_id: "node-b".to_owned(),
        bytes: 10,
        verified_at_ms: 21,
        last_seen_at_ms: 21,
    };
    assert!(store
        .fixture_complete_cluster_fragment_index(&claimed, &rebuilt, &location, 21)
        .await
        .expect("complete repair"));
    assert_eq!(
        store
            .cluster_fragment_index_artifact(&replacement.cache_key)
            .await
            .expect("artifact")
            .expect("published artifact")
            .blob_sha256,
        "e".repeat(64)
    );
    assert_eq!(
        store
            .cluster_fragment_index_locations(&replacement.cache_key)
            .await
            .expect("locations")
            .into_iter()
            .map(|location| location.node_id)
            .collect::<Vec<_>>(),
        vec!["node-b".to_owned()]
    );
    assert!(store
        .cluster_fragment_index_artifact(&original_key)
        .await
        .expect("original artifact")
        .is_some());
}

#[tokio::test]
async fn ready_artifact_at_the_attempt_limit_gets_a_fresh_repair_budget() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let original = job(1, 10, 10);
    let seeded = original.clone();
    store
        .with_conn(move |conn| {
            conn.execute(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 5, 5, 0, 1, 1)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                ],
            )?;
            conn.execute(
                "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 1)",
                params![
                    seeded.cache_key,
                    seeded.file_id,
                    seeded.source_size,
                    seeded.source_mtime,
                    seeded.source_sha256,
                    seeded.pipeline_sha256,
                    "e".repeat(64),
                ],
            )?;
            Ok(())
        })
        .await
        .expect("seed exhausted ready artifact");

    let mut repair = original;
    let now = QUEUE_ELIGIBILITY_MS.saturating_add(10);
    repair.not_before_ms = now;
    repair.created_at_ms = now;
    assert!(store
        .requeue_cluster_fragment_index(&repair)
        .await
        .expect("requeue"));
    let claimed = store
        .fixture_claim_cluster_fragment_index("node-b", &[], now, now.saturating_add(1_000))
        .await
        .expect("claim")
        .expect("fresh repair claim");
    assert_eq!(claimed.attempts, 1);
    assert_eq!(claimed.created_at_ms, now);
}

#[tokio::test]
async fn node_local_exclusions_skip_an_unreadable_head_job() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let first = job(1, 10, 10);
    let mut second = job(2, 20, 20);
    second.source_sha256 = "c".repeat(64);
    second.cache_key = cluster_fragment_index_key(
        second.file_id,
        second.source_size,
        second.source_mtime,
        &second.source_sha256,
        &second.pipeline_sha256,
    )
    .expect("second key");
    assert!(store
        .enqueue_cluster_fragment_index(&first)
        .await
        .expect("enqueue first"));
    assert!(store
        .enqueue_cluster_fragment_index(&second)
        .await
        .expect("enqueue second"));

    let claimed = store
        .fixture_claim_cluster_fragment_index(
            "node-b",
            std::slice::from_ref(&first.cache_key),
            20,
            1_020,
        )
        .await
        .expect("claim")
        .expect("later runnable job");
    assert_eq!(claimed.cache_key, second.cache_key);
}

#[tokio::test]
async fn exclusions_skip_more_than_128_unreadable_head_jobs() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let mut exclusions = Vec::new();
    let mut runnable = String::new();
    for sequence in 1_i64..=130 {
        let mut candidate = job(1, 10, sequence);
        candidate.source_sha256 = format!("{sequence:064x}");
        candidate.cache_key = cluster_fragment_index_key(
            candidate.file_id,
            candidate.source_size,
            candidate.source_mtime,
            &candidate.source_sha256,
            &candidate.pipeline_sha256,
        )
        .expect("candidate key");
        assert!(store
            .enqueue_cluster_fragment_index(&candidate)
            .await
            .expect("enqueue candidate"));
        if sequence < 130 {
            exclusions.push(candidate.cache_key);
        } else {
            runnable = candidate.cache_key;
        }
    }

    let claimed = store
        .fixture_claim_cluster_fragment_index("node-b", &exclusions, 130, 1_130)
        .await
        .expect("claim")
        .expect("later runnable job");
    assert_eq!(claimed.cache_key, runnable);
}

#[tokio::test]
async fn expired_unreadable_queue_cannot_wedge_later_admission() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            let mut insert = conn.prepare(
                "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, owner_node_id, fence, lease_expires_ms,
                       attempts, not_before_ms, created_at_ms, updated_at_ms)
                     VALUES (?1, 1, 100, 10, ?2, ?3, ?4, ?5, 0, ?6, ?7, 1, 1, 1)",
            )?;
            for sequence in 0_i64..MAX_ACTIVE_JOBS {
                let crashed = sequence >= MAX_ACTIVE_JOBS / 2;
                insert.execute(params![
                    format!("{sequence:064x}"),
                    format!("{:064x}", sequence.saturating_add(1)),
                    "b".repeat(64),
                    if crashed { "running" } else { "queued" },
                    crashed.then_some("lost-node"),
                    crashed.then_some(1_i64),
                    if crashed {
                        crate::store::fragment_index_cluster::DEFAULT_ANALYSIS_MAX_ATTEMPTS
                    } else {
                        0
                    },
                ])?;
            }
            Ok(())
        })
        .await
        .expect("fill unreadable queue");

    let now = QUEUE_ELIGIBILITY_MS.saturating_add(10);
    let mut readable = job(2, 20, now);
    readable.source_sha256 = "f".repeat(64);
    readable.pipeline_sha256 = "e".repeat(64);
    readable.cache_key = cluster_fragment_index_key(
        readable.file_id,
        readable.source_size,
        readable.source_mtime,
        &readable.source_sha256,
        &readable.pipeline_sha256,
    )
    .expect("readable key");
    assert!(store
        .enqueue_cluster_fragment_index(&readable)
        .await
        .expect("admit after eligibility window"));
    let claimed = store
        .fixture_claim_cluster_fragment_index("node-b", &[], now, now.saturating_add(1_000))
        .await
        .expect("claim")
        .expect("later readable job");
    assert_eq!(claimed.cache_key, readable.cache_key);
}

#[tokio::test]
async fn failed_repair_cannot_bypass_the_active_queue_cap() {
    // Repair is automatic work and cannot consume the foreground reserve.
    const MAX_ACTIVE_JOBS: i64 = (crate::store::background_jobs::MAX_ACTIVE_JOBS
        - crate::store::background_jobs::FOREGROUND_RESERVED_JOBS)
        as i64;
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let mut repair = job(2, 20, 100);
    repair.source_sha256 = "f".repeat(64);
    repair.pipeline_sha256 = "e".repeat(64);
    repair.cache_key = cluster_fragment_index_key(
        repair.file_id,
        repair.source_size,
        repair.source_mtime,
        &repair.source_sha256,
        &repair.pipeline_sha256,
    )
    .expect("repair key");
    let seeded_repair = repair.clone();
    store
            .with_conn(move |conn| {
                conn.execute(
                    "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, state, fence, attempts, not_before_ms,
                       created_at_ms, updated_at_ms, last_error_code)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'failed', 1, 0, 1, 1, 1,
                       'queue_expired')",
                    params![
                        seeded_repair.cache_key,
                        seeded_repair.file_id,
                        seeded_repair.source_size,
                        seeded_repair.source_mtime,
                        seeded_repair.source_sha256,
                        seeded_repair.pipeline_sha256,
                    ],
                )?;
                conn.execute(
                    "INSERT INTO cluster_fragment_index_artifacts
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 1)",
                    params![
                        seeded_repair.cache_key,
                        seeded_repair.file_id,
                        seeded_repair.source_size,
                        seeded_repair.source_mtime,
                        seeded_repair.source_sha256,
                        seeded_repair.pipeline_sha256,
                        "d".repeat(64),
                    ],
                )?;
                let mut insert = conn.prepare(
                    "INSERT INTO background_jobs
                      (id, kind, payload_version, payload_json, dedupe_key, priority,
                       state, not_before_ms, created_at_ms, updated_at_ms)
                     VALUES (?1, 'fragment_index_build', 1, ?2, ?3, 0, 'queued', 100, 100, 100)",
                )?;
                for sequence in 0_i64..MAX_ACTIVE_JOBS {
                    insert.execute(params![
                        uuid::Uuid::from_u128(sequence as u128 + 1).to_string(),
                        serde_json::json!({"kind": "fragment_index_build", "file_id": 1,
                            "source_generation": "fixture:1", "source_size": 100, "source_mtime": 10,
                            "source_sha256": "a".repeat(64), "cache_key": format!("{sequence:064x}"),
                            "pipeline_digest": "b".repeat(64)}).to_string(),
                        format!("capacity:{sequence}"),
                    ])?;
                }
                Ok(())
            })
            .await
            .expect("seed full queue and failed repair");

    assert!(!store
        .requeue_cluster_fragment_index(&repair)
        .await
        .expect("full requeue"));
    let active = store
        .with_read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM background_jobs
                      WHERE state IN ('queued', 'running')",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(Into::into)
        })
        .await
        .expect("active count");
    assert_eq!(active, MAX_ACTIVE_JOBS);

    store
        .with_conn(|conn| {
            conn.execute(
                "UPDATE background_jobs SET state = 'failed'
                      WHERE id = ?1",
                params![uuid::Uuid::from_u128(1).to_string()],
            )?;
            Ok(())
        })
        .await
        .expect("free one slot");
    assert!(store
        .requeue_cluster_fragment_index(&repair)
        .await
        .expect("requeue with capacity"));
}

#[tokio::test]
async fn retention_prunes_only_terminal_artifacts_without_recent_holders() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let stale = job(1, 10, 10);
    let mut current = job(2, 20, 10);
    current.source_sha256 = "c".repeat(64);
    current.pipeline_sha256 = "d".repeat(64);
    current.cache_key = cluster_fragment_index_key(
        current.file_id,
        current.source_size,
        current.source_mtime,
        &current.source_sha256,
        &current.pipeline_sha256,
    )
    .expect("current key");
    let stale_key = stale.cache_key.clone();
    let current_key = current.cache_key.clone();
    let stale_seed = stale.clone();
    let current_seed = current.clone();
    store
        .with_conn(move |conn| {
            for candidate in [&stale_seed, &current_seed] {
                conn.execute(
                    "INSERT INTO cluster_fragment_index_jobs
                          (cache_key, file_id, source_size, source_mtime, source_sha256,
                           pipeline_sha256, state, fence, attempts, not_before_ms,
                           created_at_ms, updated_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 1, 1, 0, 10, 10)",
                    params![
                        candidate.cache_key,
                        candidate.file_id,
                        candidate.source_size,
                        candidate.source_mtime,
                        candidate.source_sha256,
                        candidate.pipeline_sha256,
                    ],
                )?;
                conn.execute(
                    "INSERT INTO cluster_fragment_index_artifacts
                          (cache_key, file_id, source_size, source_mtime, source_sha256,
                           pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 10, 'node-a', 10)",
                    params![
                        candidate.cache_key,
                        candidate.file_id,
                        candidate.source_size,
                        candidate.source_mtime,
                        candidate.source_sha256,
                        candidate.pipeline_sha256,
                        "e".repeat(64),
                    ],
                )?;
            }
            conn.execute(
                "INSERT INTO cluster_fragment_index_locations
                      (cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms)
                     VALUES (?1, 'node-a', 10, 20, 20), (?2, 'node-a', 10, 200, 200)",
                params![stale_key, current_key],
            )?;
            Ok(())
        })
        .await
        .expect("seed artifacts");

    assert_eq!(
        store
            .prune_cluster_fragment_indexes(100, 128)
            .await
            .expect("prune"),
        vec![stale.cache_key.clone()]
    );
    assert!(store
        .cluster_fragment_index_artifact(&stale.cache_key)
        .await
        .expect("stale lookup")
        .is_none());
    assert!(store
        .cluster_fragment_index_artifact(&current.cache_key)
        .await
        .expect("current lookup")
        .is_some());
}

/// The delete is given candidate keys, but its limit counts rows. Keys with
/// several targets and equal times must still lose exactly the oldest rows.
#[tokio::test]
async fn retention_removes_the_oldest_rows_across_targets_and_equal_times() {
    async fn rows(store: &SqliteStore) -> Vec<(i64, String, String)> {
        store
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT updated_at_ms, cache_key, target_node_id
                       FROM cluster_fragment_index_jobs
                      ORDER BY updated_at_ms, cache_key, target_node_id",
                )?;
                let rows = statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
            .expect("remaining jobs")
    }
    for limit in 1..=4 {
        let store = SqliteStore::open_in_memory().expect("store");
        seed_files(&store).await;
        store
            .with_conn(|conn| {
                for (key, target, updated) in [
                    ("a", "one", 30),
                    ("a", "two", 10),
                    ("b", "one", 10),
                    ("b", "two", 10),
                    ("b", "three", 20),
                    ("c", "one", 10),
                    ("d", "one", 20),
                    ("d", "two", 40),
                    ("e", "one", 5),
                ] {
                    conn.execute(
                        "INSERT INTO cluster_fragment_index_jobs
                          (cache_key, target_node_id, file_id, source_size, source_mtime,
                           source_sha256, pipeline_sha256, state, not_before_ms,
                           created_at_ms, updated_at_ms)
                         VALUES (?1, ?2, 1, 100, 10, 'source', 'pipeline', 'cancelled', 0, 1, ?3)",
                        params![key, target, updated],
                    )?;
                }
                Ok(())
            })
            .await
            .expect("seed jobs");
        let mut expected = rows(&store).await;
        assert_eq!(expected.len(), 9);
        while !expected.is_empty() {
            store
                .prune_cluster_fragment_indexes(100, limit)
                .await
                .expect("prune");
            expected.drain(..expected.len().min(limit as usize));
            assert_eq!(rows(&store).await, expected, "limit {limit}");
        }
    }
}

#[tokio::test]
async fn content_analysis_retry_survives_foreground_rediscovery_and_six_hours() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let original = job(1, 10, 1);
    assert!(store
        .enqueue_cluster_fragment_index(&original)
        .await
        .expect("enqueue"));
    let claimed = store
        .fixture_claim_cluster_fragment_index("node-a", &[], 10, 1_000)
        .await
        .expect("claim")
        .expect("claimed job");
    assert_eq!(claimed.attempts, 1);
    assert!(store
        .fixture_fail_cluster_fragment_index_typed(&crate::queue_fixture::FragmentFailureFixture {
            cache_key: claimed.cache_key.clone(),
            target_node_id: claimed.target_node_id.clone(),
            node_id: "node-a".to_owned(),
            fence: claimed.fence,
            code: crate::content_analysis::IndexFailureCode::IndexProbeTimeout,
            transient_allowlisted: false,
            diagnostic: crate::content_analysis::IndexDiagnostic::default(),
            now_ms: 20,
        },)
        .await
        .expect("typed failure"));

    let mut rediscovered = original.clone();
    rediscovered.priority = "foreground".to_owned();
    rediscovered.trigger = "foreground".to_owned();
    rediscovered.not_before_ms = 30;
    rediscovered.created_at_ms = 30;
    assert!(store
        .enqueue_cluster_fragment_index(&rediscovered)
        .await
        .expect("foreground rediscovery"));

    let (attempts, not_before_ms, deadline_ms, code, history) = store
        .with_read(move |conn| {
            conn.query_row(
                "SELECT attempts, not_before_ms, index_retry_deadline_ms,
                            COALESCE(last_error_code, ''), attempt_errors
                       FROM cluster_fragment_index_jobs
                      WHERE cache_key = ?1 AND target_node_id = ?2",
                params![claimed.cache_key, claimed.target_node_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .map_err(Into::into)
        })
        .await
        .expect("retry state");
    assert_eq!(attempts, 1);
    assert_eq!(
        not_before_ms,
        20 + crate::content_analysis::INDEX_RETRY_BASE_MS
    );
    assert_eq!(
        deadline_ms,
        20 + crate::content_analysis::INDEX_RETRY_WINDOW_MS
    );
    assert_eq!(code, "index_probe_timeout");
    assert_eq!(history, "index_probe_timeout");

    let six_hours = 6 * 60 * 60 * 1_000;
    let retried = store
        .fixture_claim_cluster_fragment_index("node-a", &[], six_hours, six_hours + 1_000)
        .await
        .expect("claim after six hours")
        .expect("retry cycle was not queue-expired");
    assert_eq!(retried.attempts, 2);
    assert_eq!(retried.index_retry_deadline_ms, deadline_ms);
}

#[tokio::test]
async fn mkv_hls_terminal_completion_repair_is_exact_and_idempotent() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let predecessor = job(1, 10, 1);
    let seeded = predecessor.clone();
    let diagnostic = crate::content_analysis::IndexDiagnostic {
        version: 1,
        code: crate::content_analysis::IndexFailureCode::IndexCompletionUnverified
            .as_str()
            .to_owned(),
        retryable: false,
        claim_fence: 4,
        attempt: 5,
        recorded_at_ms: 50,
        ..Default::default()
    }
    .encode_bounded()
    .expect("bounded terminal diagnostic")
    .replace("\"code\":", "\"code\" : ");
    store
            .with_conn(move |conn| {
                conn.execute(
                    "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, target_node_id, state, fence, attempts,
                       not_before_ms, last_error_code, index_diagnostic_json,
                       created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'failed', 4, 5,
                             9223372036854775807, 'attempt_limit', ?8, 1, 50)",
                    params![
                        seeded.cache_key,
                        seeded.file_id,
                        seeded.source_size,
                        seeded.source_mtime,
                        seeded.source_sha256,
                        seeded.pipeline_sha256,
                        seeded.target_node_id,
                        diagnostic,
                    ],
                )?;
                conn.execute(
                    "INSERT INTO cluster_fragment_index_jobs
                      (cache_key, file_id, source_size, source_mtime, source_sha256,
                       pipeline_sha256, target_node_id, state, fence, attempts,
                       not_before_ms, last_error_code, index_diagnostic_json,
                       created_at_ms, updated_at_ms)
                     VALUES ('nested-code-decoy', ?1, ?2, ?3, ?4, ?5, 'node-b',
                             'failed', 4, 5, 9223372036854775807, 'attempt_limit',
                             '{\"version\":1,\"code\":\"index_process_failed\",\"stderr_tail\":[\"{\\\"code\\\":\\\"index_completion_unverified\\\"}\"]}',
                             1, 50)",
                    params![
                        seeded.file_id,
                        seeded.source_size,
                        seeded.source_mtime,
                        seeded.source_sha256,
                        seeded.pipeline_sha256,
                    ],
                )?;
                conn.execute(
                    "INSERT INTO analysis_requests
                      (request_id, file_id, source_size, source_mtime, component,
                       pipeline_version, video_identity, requested_generation,
                       priority, trigger, force_rebuild, target_node_id, state,
                       fence, attempts, not_before_ms, result_cache_key,
                       last_error_code, created_at_ms, updated_at_ms)
                     VALUES ('legacy-request', ?1, ?2, ?3, 'fragment_index',
                             'engine-v1', 'video-a', 'legacy-generation',
                             'normal', 'background', 0, ?4, 'failed', 1, 1, 50,
                             ?5, 'truncated', 1, 50)",
                    params![
                        seeded.file_id,
                        seeded.source_size,
                        seeded.source_mtime,
                        seeded.target_node_id,
                        seeded.cache_key,
                    ],
                )?;
                Ok(())
            })
            .await
            .expect("seed legacy failure");

    let candidates = store
        .preview_analysis_index_repairs(None, 10)
        .await
        .expect("preview");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].eligibility, "eligible");
    assert_eq!(candidates[0].video_identity, "video-a");
    assert_eq!(candidates[0].cause, "index_completion_unverified");
    let first = store
        .apply_analysis_index_repair(&candidates[0], "repair-one", 100)
        .await
        .expect("first apply");
    assert_eq!(first.status, "created");
    let repeated = store
        .apply_analysis_index_repair(&candidates[0], "repair-two", 101)
        .await
        .expect("repeated apply");
    assert_eq!(repeated.status, "already_created");
    assert_eq!(repeated.successor_request_id, "repair-one");

    let (receipts, successors, predecessor_state) = store
        .with_read(move |conn| {
            Ok((
                conn.query_row("SELECT COUNT(*) FROM analysis_index_repairs", [], |row| {
                    row.get::<_, i64>(0)
                })?,
                conn.query_row(
                    "SELECT COUNT(*) FROM analysis_requests
                          WHERE request_id IN ('repair-one','repair-two')",
                    [],
                    |row| row.get::<_, i64>(0),
                )?,
                conn.query_row(
                    "SELECT state FROM cluster_fragment_index_jobs WHERE cache_key = ?1",
                    params![predecessor.cache_key],
                    |row| row.get::<_, String>(0),
                )?,
            ))
        })
        .await
        .expect("repair counts");
    assert_eq!(receipts, 1);
    assert_eq!(successors, 1);
    assert_eq!(predecessor_state, "failed");
}

/// The subtitle-source store's miss reason reads this: which nodes built
/// the artifacts a node holds for one file's current source.
#[tokio::test]
async fn fragment_index_builders_held_by_names_who_built_what_a_node_holds() {
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .with_conn(|conn| {
            for (key, file_id, size, mtime, builder) in [
                ("k-built-here", 7_i64, 100_i64, 10_i64, "node-a"),
                ("k-hydrated", 7, 100, 10, "node-b"),
                ("k-older-source", 7, 99, 9, "node-c"),
                ("k-other-file", 8, 100, 10, "node-d"),
            ] {
                conn.execute(
                    "INSERT INTO cluster_fragment_index_artifacts
                          (cache_key, file_id, source_size, source_mtime, source_sha256,
                           pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, 10, ?6, 10)",
                    params![key, file_id, size, mtime, "e".repeat(64), builder],
                )?;
            }
            for (key, node) in [
                ("k-built-here", "node-a"),
                ("k-hydrated", "node-a"),
                ("k-older-source", "node-a"),
                ("k-other-file", "node-a"),
                ("k-hydrated", "node-z"),
            ] {
                conn.execute(
                    "INSERT INTO cluster_fragment_index_locations
                          (cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms)
                         VALUES (?1, ?2, 10, 10, 10)",
                    params![key, node],
                )?;
            }
            Ok(())
        })
        .await
        .expect("seed artifacts and locations");

    assert_eq!(
        store
            .fragment_index_builders_held_by("node-a", 7, 100, 10)
            .await
            .expect("read"),
        vec!["node-a".to_owned(), "node-b".to_owned()],
        "this source only, built here and hydrated from node-b"
    );
    assert_eq!(
        store
            .fragment_index_builders_held_by("node-z", 7, 100, 10)
            .await
            .expect("read"),
        vec!["node-b".to_owned()],
        "a node that only hydrated"
    );
    assert!(store
        .fragment_index_builders_held_by("node-q", 7, 100, 10)
        .await
        .expect("read")
        .is_empty());
}

async fn fill_backlog(store: &SqliteStore, count: i64, engine: String, prefix: &'static str) {
    store
        .with_conn(move |conn| {
            conn.execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
                 INSERT INTO analysis_requests
                   (request_id, file_id, source_size, source_mtime, component,
                    pipeline_version, video_identity, requested_generation,
                    expected_predecessor_generation, priority, trigger, force_rebuild,
                    target_node_id, state, fence, attempts, not_before_ms,
                    cancel_requested, created_at_ms, updated_at_ms)
                 SELECT ?2 || i, 2, 100, 20, 'fragment_index', ?3, 'v' || i,
                        ?2 || 'gen' || i, '', 'normal', 'background', 0,
                        'node-a', 'queued', 0, 0, 0, 0, 1, 1 FROM n",
                rusqlite::params![count, prefix, engine],
            )?;
            Ok(())
        })
        .await
        .expect("bulk fill");
}

/// The active ceiling holds runnable work, not stranded backlog: with the
/// table at 4,096 active fragment-index rows under a retired engine, a
/// current-engine enqueue is admitted when the live set is known, refused
/// when it is not (every active row counts, as before), and the hard bound
/// of 4 x the ceiling still refuses.
#[tokio::test]
async fn stranded_backlog_does_not_hold_the_ceiling_against_runnable_work() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let live = "a".repeat(64);
    let retired = "b".repeat(64);
    fill_backlog(&store, MAX_ACTIVE_JOBS, retired.clone(), "stranded-").await;
    let request = |id: &str| NewAnalysisRequest {
        request_id: id.to_owned(),
        file_id: 1,
        source_size: 100,
        source_mtime: 10,
        component: "fragment_index".to_owned(),
        pipeline_version: live.clone(),
        video_identity: id.to_owned(),
        requested_generation: format!("{id}-generation"),
        priority: "normal".to_owned(),
        trigger: "background".to_owned(),
        force_rebuild: false,
        target_node_id: "node-a".to_owned(),
        not_before_ms: 0,
        created_at_ms: 2,
    };
    let live_set = crate::store::LiveAnalysisEngines {
        engines: [("node-a".to_owned(), live.clone())].into(),
        members: None,
    };
    let unknown = store.enqueue_analysis_request(&request("unknown")).await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::AnalysisAdmission(
                crate::error::AnalysisAdmissionRefusal::QueueFull
            ))
        ),
        "an unknown live set counts every active row, and the table is at the ceiling"
    );
    store
        .enqueue_analysis_request_with(&request("runnable"), Some(&live_set))
        .await
        .expect("stranded backlog does not hold the ceiling against a live engine");

    // Fill to the hard bound with more backlog: now even runnable work waits.
    fill_backlog(
        &store,
        MAX_ACTIVE_JOBS * crate::store::fragment_index_cluster::ANALYSIS_BACKLOG_BOUND_FACTOR
            - MAX_ACTIVE_JOBS
            - 1,
        retired,
        "bound-",
    )
    .await;
    let refused = store
        .enqueue_analysis_request_with(&request("over-bound"), Some(&live_set))
        .await;
    assert!(matches!(
        refused,
        Err(StoreError::AnalysisAdmission(
            crate::error::AnalysisAdmissionRefusal::BacklogFull
        ))
    ));
    let joined = store
        .enqueue_analysis_request_with(&request("runnable"), Some(&live_set))
        .await
        .expect("deduplicate even at the hard bound");
    assert_eq!(joined.request_id, "runnable");
}

/// A failed index request that names no target (only an old row can: the
/// enqueue refuses one) is never retired by an inventory, which does not say
/// whether it covers every member. Nor is one whose target is missing from it.
#[tokio::test]
async fn a_failure_is_retired_only_when_its_target_moved_on_and_nobody_runs_its_engine() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .enqueue_analysis_request(&request("failure", false, 10))
        .await
        .expect("enqueue");
    let claimed = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim")
        .expect("request");
    assert!(store
        .fail_analysis_request("failure", "node-a", claimed.fence, "index_source_io", 11)
        .await
        .expect("fail"));
    let own = claimed.pipeline_version.as_str();
    for (step, (target, engines, actionable)) in [
        ("node-a", vec![("node-a", own)], true),
        ("node-a", vec![("node-a", "another")], false),
        (
            "node-a",
            vec![("node-a", "another"), ("node-b", "another")],
            false,
        ),
        // node-b may claim it across nodes.
        ("node-a", vec![("node-a", "another"), ("node-b", own)], true),
        ("node-a", vec![("node-b", "another")], true),
        ("", vec![("node-b", "another")], true),
        ("", vec![("node-a", "another"), ("node-b", "another")], true),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .with_conn(move |conn| {
                conn.execute(
                    "UPDATE analysis_requests SET target_node_id = ?1 WHERE request_id = 'failure'",
                    params![target],
                )
                .map_err(Into::into)
            })
            .await
            .expect("retarget");
        let live = crate::store::LiveAnalysisEngines {
            engines: engines
                .iter()
                .map(|(node, engine)| ((*node).to_owned(), (*engine).to_owned()))
                .collect(),
            members: None,
        };
        let case = format!("target {target:?}, inventory {engines:?}");
        let summary = store
            .analysis_status_summary(Some(&live))
            .await
            .expect("summary");
        assert_eq!(summary.attention, i64::from(actionable), "{case}");
        let offered = store
            .reopenable_analysis_requests(None, None, 10, Some(&live))
            .await
            .expect("reopenable");
        assert_eq!(!offered.is_empty(), actionable, "{case}");
        let successor = format!("again-{step}");
        let retried = store
            .retry_analysis_request_admin("failure", &successor, 20, Some(&live))
            .await
            .expect("retry");
        // A retired failure gets no successor: it is settled as superseded.
        let retried = retried.expect("the successor, or the settled request");
        assert_eq!(
            (
                retried.request_id.as_str(),
                retried.state.as_str(),
                retried.last_error_code.as_str()
            ),
            if actionable {
                (successor.as_str(), "queued", "")
            } else {
                ("failure", "failed", "pipeline_superseded")
            },
            "{case}"
        );
        let queued = store.analysis_request(&successor).await.expect("successor");
        assert_eq!(queued.is_some(), actionable, "{case}");
        // The next case starts from the failure alone, as it failed.
        store
            .with_conn(move |conn| {
                conn.execute(
                    "DELETE FROM analysis_requests WHERE request_id <> 'failure'",
                    [],
                )?;
                conn.execute(
                    "UPDATE analysis_requests SET last_error_code = 'index_source_io' WHERE request_id = 'failure'",
                    [],
                )
                .map_err(Into::into)
            })
            .await
            .expect("drop the successor");
    }
}

/// The enqueue cap's half of the rule: a submitted request is backlog while
/// its build waits for an engine nobody runs, and work once somebody owns it.
#[tokio::test]
async fn a_submitted_request_is_stranded_only_while_its_build_is_unclaimed() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let stranded = |live: &str| {
        let sql = format!(
            "SELECT COUNT(*) FROM analysis_requests WHERE state = 'submitted' AND {}",
            crate::store::fragment_index_cluster::analysis_request_stranded_sql("?1")
        );
        let live = serde_json::json!([live]).to_string();
        store.with_conn(move |conn| {
            conn.query_row(&sql, params![live], |row| row.get::<_, i64>(0))
                .map_err(Into::into)
        })
    };
    store
        .enqueue_analysis_request(&request("submitted", false, 10))
        .await
        .expect("enqueue");
    let claimed = store
        .claim_analysis_request("node-a", 10, 1_010)
        .await
        .expect("claim")
        .expect("request");
    let build = NewClusterFragmentIndexJob {
        trigger: claimed.trigger.clone(),
        target_node_id: claimed.target_node_id.clone(),
        ..job(1, 10, 11)
    };
    assert!(store
        .submit_fragment_index_analysis(&claimed, &build, 11)
        .await
        .expect("submit"));
    assert_eq!(stranded("another-engine").await.expect("count"), 1);
    assert_eq!(stranded("test-pipeline").await.expect("count"), 0);
    store
        .fixture_claim_cluster_fragment_index("node-a", &[], 11, 1_011)
        .await
        .expect("claim build")
        .expect("build");
    assert_eq!(stranded("another-engine").await.expect("count"), 0);
}

/// Contract-owned copy work is runnable on its own dispatcher. A full queue
/// can still join and settle admitted work, making space for the next request.
#[tokio::test]
async fn saturated_queue_drains_without_rewriting_copy_coordinators() {
    use crate::error::AnalysisAdmissionRefusal::{GenerationConflict, QueueFull, SourceChanged};
    use crate::store::LiveAnalysisEngines;
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let engine = "a".repeat(64);
    let inventory = LiveAnalysisEngines {
        engines: [("node-a".to_owned(), engine.clone())].into(),
        members: None,
    };
    let mut historical = request("historical", false, 1);
    historical.pipeline_version.clone_from(&engine);
    store
        .enqueue_analysis_request(&historical)
        .await
        .expect("admit historical request");
    let claim = store
        .claim_analysis_request_compatible("node-a", Some(&engine), 2, 1000)
        .await
        .expect("claim historical request")
        .expect("historical request");
    assert!(store
        .complete_analysis_request(&claim, "historical-result", 3)
        .await
        .expect("settle historical request"));

    fill_backlog(&store, MAX_ACTIVE_JOBS - 1, engine.clone(), "active-").await;
    let mut copy = request("copy", false, 1);
    copy.pipeline_version = format!("{}3", crate::store::analysis_coordination::PIPELINE_PREFIX);
    let coordinator = store
        .enqueue_analysis_request(&copy)
        .await
        .expect("copy request");
    assert!(!inventory.is_stranded(&coordinator));
    let next = request("next", true, 2);
    assert!(matches!(
        store
            .enqueue_analysis_request_with(&next, Some(&inventory))
            .await,
        Err(StoreError::AnalysisAdmission(QueueFull))
    ));
    let mut stale = next.clone();
    stale.source_size += 1;
    assert!(matches!(
        store
            .enqueue_analysis_request_with(&stale, Some(&inventory))
            .await,
        Err(StoreError::AnalysisAdmission(SourceChanged))
    ));
    copy.request_id = "duplicate-copy".into();
    let joined = store
        .enqueue_analysis_request_with(&copy, Some(&inventory))
        .await
        .expect("join without another slot");
    assert_eq!(joined.request_id, coordinator.request_id);
    copy.request_id.clone_from(&historical.request_id);
    let joined = store
        .enqueue_analysis_request_with(&copy, Some(&inventory))
        .await
        .expect("join eligible work even with a reused request ID");
    assert_eq!(joined.request_id, coordinator.request_id);
    let collision = NewAnalysisRequest {
        request_id: historical.request_id,
        ..next.clone()
    };
    assert!(matches!(
        store
            .enqueue_analysis_request_with(&collision, Some(&inventory))
            .await,
        Err(StoreError::AnalysisAdmission(GenerationConflict))
    ));
    let running = store
        .claim_analysis_request_compatible("node-a", Some(&engine), 10, 1000)
        .await
        .expect("claim")
        .expect("runnable");
    assert!(store
        .complete_analysis_request(&running, "published-result", 11)
        .await
        .expect("complete under saturation"));
    assert_eq!(
        store
            .enqueue_analysis_request_with(&next, Some(&inventory))
            .await
            .expect("freed slot")
            .request_id,
        "next"
    );
}

/// The subtitle-source twin of the cap above (review S6): stranded
/// fragment-index backlog at the ceiling refused every subtitle source
/// enqueue too, live set or not. Now the live set admits it, an unknown set
/// still counts every row, and the hard bound still refuses.
#[tokio::test]
async fn stranded_backlog_does_not_hold_the_ceiling_against_a_subtitle_source() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    let live = crate::store::LiveAnalysisEngines {
        engines: [("node-a".to_owned(), "a".repeat(64))].into(),
        members: None,
    };
    fill_backlog(&store, MAX_ACTIVE_JOBS, "b".repeat(64), "stranded-").await;
    let stamp = |file_id: i64, mtime: i64| SubtitleSourceStamp {
        file_id,
        source_size: 100,
        source_mtime: mtime,
        pipeline_version: "subtitle-source-v1".to_owned(),
    };
    assert!(
        store
            .enqueue_or_promote_subtitle_source(&stamp(1, 10), "normal", 5)
            .await
            .is_err(),
        "an unknown live set counts every active row, and the table is at the ceiling"
    );
    let admitted = store
        .enqueue_or_promote_subtitle_source_with(&stamp(1, 10), "normal", 5, Some(&live))
        .await
        .expect("stranded backlog does not hold the ceiling against a subtitle source")
        .expect("inside the repair budget");
    assert_eq!(
        (admitted.component.as_str(), admitted.state.as_str()),
        ("subtitle_source", "queued")
    );
    fill_backlog(
        &store,
        MAX_ACTIVE_JOBS * crate::store::fragment_index_cluster::ANALYSIS_BACKLOG_BOUND_FACTOR
            - MAX_ACTIVE_JOBS
            - 1,
        "b".repeat(64),
        "bound-",
    )
    .await;
    assert!(store
        .enqueue_or_promote_subtitle_source_with(&stamp(2, 20), "normal", 6, Some(&live))
        .await
        .is_err());
}

/// Both twins of both enqueues (an analysis request and a subtitle source)
/// carry the same runnable-versus-backlog cap, through the one stranded rule,
/// so the SQLite behaviour above is the replicated one too (the replicated
/// twin cannot be filled to 16,384 rows inside a unit run; store_contract
/// runs the cap path on both backends with a live set).
#[test]
fn both_enqueue_twins_measure_the_ceiling_against_runnable_work() {
    let sqlite = include_str!("../fragment_index_cluster.rs");
    let hiqlite = include_str!("../../hiqlite_fragment_index_cluster.rs");
    for (name, source, placeholders) in [
        (
            "sqlite",
            sqlite,
            [("?18", "?16 * ?19"), ("?11", "?9 * ?12")],
        ),
        (
            "hiqlite",
            hiqlite,
            [("$18", "$16 * $19"), ("$15", "$13 * $16")],
        ),
    ] {
        for (method, (live, factor)) in [
            "async fn enqueue_analysis_request_with(",
            "async fn enqueue_or_promote_subtitle_source_with(",
        ]
        .into_iter()
        .zip(placeholders)
        {
            let start = source
                .find(method)
                .unwrap_or_else(|| panic!("{name}: {method}"));
            let body = &source[start..];
            let body = &body[..body[1..]
                .find("\n    async fn ")
                .map_or(body.len(), |end| end + 1)];
            assert!(
                body.contains(&format!("analysis_request_stranded_sql(\"{live}\")"))
                    && body.contains("AND NOT {stranded})"),
                "{name} {method}: runnable rows exclude stranded fragment-index backlog"
            );
            assert!(
                body.contains(factor),
                "{name} {method}: the hard bound on all active rows"
            );
        }
    }
}

/// Reopen by cause selects only that cause.
#[tokio::test]
async fn reopen_selects_by_last_error_code() {
    let store = SqliteStore::open_in_memory().expect("store");
    seed_files(&store).await;
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO analysis_requests
                   (request_id, file_id, source_size, source_mtime, component,
                    pipeline_version, video_identity, requested_generation,
                    expected_predecessor_generation, priority, trigger, force_rebuild,
                    target_node_id, state, fence, attempts, not_before_ms,
                    cancel_requested, last_error_code, created_at_ms, updated_at_ms)
                 VALUES
                   ('retired', 1, 100, 10, 'fragment_index', 'e', 'v', 'g1', '', 'normal',
                    'background', 0, 'node-a', 'failed', 0, 0, 0, 0,
                    'pipeline_version_unavailable', 1, 1),
                   ('limit', 2, 100, 20, 'fragment_index', 'e', 'v', 'g2', '', 'normal',
                    'background', 0, 'node-a', 'failed', 0, 3, 0, 0, 'attempt_limit', 1, 2)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("seed failed rows");
    let all = store
        .reopenable_analysis_requests(None, None, 10, None)
        .await
        .expect("all");
    assert_eq!(all.len(), 2);
    let one = store
        .reopenable_analysis_requests(Some("fragment_index"), Some("attempt_limit"), 10, None)
        .await
        .expect("by code");
    assert_eq!(
        one.iter()
            .map(|row| row.request_id.as_str())
            .collect::<Vec<_>>(),
        ["limit"]
    );
}

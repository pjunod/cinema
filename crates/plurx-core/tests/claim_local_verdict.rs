//! The claim local verdict (docs/cluster/CLAIM-LOCAL-VERDICT-BUILD.md §5.2).
//!
//! An embedded voter reads its own applied replica before it claims: a claim
//! the replica shows the claim statement refusing is skipped, with the failing
//! predicate group named, and costs neither the authoritative pre-read nor a
//! proposal. The SQLite store is its own authority and keeps proposing; on the
//! same state its proposal is the statement itself refusing, which pairs every
//! blocked verdict with a real refusal.
#![cfg(feature = "hiqlite-store")]

use hiqlite::{params, Client, Node, NodeConfig};
use plurx_core::store::background_jobs::{
    BackgroundJobStore, CandidateQuery, ClaimBlock, ClaimJob, ClaimOutcome, ClaimPath, EnqueueJob,
    JobKind, JobPayload, JobRequest, JobSettlement, JobToken, SettleJob, MAX_PAGE_SIZE,
};
use plurx_core::store::background_jobs_resources::SUBTITLE_PROMOTION_SLOT;
use plurx_core::store::{HiqliteAuthStore, SqliteStore};
use std::{borrow::Cow, path::Path, time::Duration};

const NOW: i64 = 10_000;

fn fragment_job(file_id: i64) -> EnqueueJob {
    EnqueueJob {
        id: uuid::Uuid::new_v4().to_string(),
        payload: JobPayload::FragmentIndexBuild {
            file_id,
            source_generation: format!("source:{file_id}"),
            source_size: 100,
            source_mtime: 1,
            source_sha256: "d".repeat(64),
            cache_key: format!("{file_id:0>64}"),
            pipeline_digest: "a".repeat(64),
        },
        dedupe_key: format!("fragment:{file_id}"),
        priority: 1,
        not_before_ms: NOW - 100,
        now_ms: NOW - 100,
        request: JobRequest {
            scope: "user:1".to_owned(),
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "b".repeat(64),
            consumer_kind: "analysis".to_owned(),
            consumer_ref: format!("analysis:{file_id}"),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    }
}

fn prepare_job(file_id: i64) -> EnqueueJob {
    EnqueueJob {
        payload: JobPayload::TranscodePrepare {
            file_id,
            source_generation: format!("source:{file_id}"),
            source_size: 100,
            source_mtime: 1,
            recipe_key: "c".repeat(64),
            target_height: 720,
            policy_generation: "policy:1".into(),
            requirements: plurx_core::domain::PretranscodeRequirements {
                version: 1,
                decoder: "h264".into(),
                acceptable_encoder_families: vec!["software".into()],
                output_contract: "hls-v1".into(),
                tone_map: false,
                output_grade: "sdr".into(),
                scratch_bytes: 1_024,
            },
            reason: "recent".into(),
        },
        dedupe_key: format!("prepare:{file_id}"),
        ..fragment_job(file_id)
    }
}

fn claim(job_id: &str, revision: i64, kind: JobKind) -> ClaimJob {
    ClaimJob {
        job_id: job_id.to_owned(),
        expected_revision: revision,
        node_id: "node-a".to_owned(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind,
        payload_version: 1,
        now_ms: NOW,
        dispatched_at_ms: NOW,
    }
}

/// The two stores under the same state. Raw rows go to both, through the
/// SQLite file and through the Raft log.
struct Pair {
    sqlite: SqliteStore,
    db: rusqlite::Connection,
    raft: Client,
    replica: HiqliteAuthStore,
}

impl Pair {
    async fn raw(&self, sql: &str) {
        self.db.execute_batch(sql).expect("SQLite raw state");
        self.raft
            .execute(sql.to_owned(), params!())
            .await
            .expect("replicated raw state");
    }

    /// One job enqueued identically on both stores.
    async fn job(&self, file_id: i64) -> String {
        self.enqueue(fragment_job(file_id)).await
    }

    /// Whether a viewer waits for work that reads this file's disk.
    async fn assert_viewer_waits(&self, file_id: i64, now_ms: i64, expected: bool) {
        for (backend, store) in [
            ("sqlite", &self.sqlite as &dyn BackgroundJobStore),
            ("replicated", &self.replica as &dyn BackgroundJobStore),
        ] {
            assert_eq!(
                store
                    .files_viewers_wait_for(vec![file_id], now_ms)
                    .await
                    .expect("viewer demand"),
                if expected { vec![file_id] } else { vec![] },
                "{backend}"
            );
        }
    }

    async fn enqueue(&self, job: EnqueueJob) -> String {
        self.sqlite
            .enqueue_job(job.clone())
            .await
            .expect("SQLite enqueue");
        self.replica
            .enqueue_job(job.clone())
            .await
            .expect("replicated enqueue");
        job.id
    }

    /// The same film, in a library of its own, on both stores.
    async fn film(&self) -> i64 {
        self.film_under("/turns").await
    }

    async fn film_under(&self, root: &str) -> i64 {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        let mut ids = Vec::new();
        for store in [
            &self.sqlite as &dyn plurx_core::store::Store,
            &self.replica as &dyn plurx_core::store::Store,
        ] {
            let library = store
                .create_library(&NewLibrary {
                    name: root.into(),
                    paths: vec![root.into()],
                    kind: LibraryKind::Movies,
                    anime: false,
                })
                .await
                .expect("library");
            let item = store
                .insert_item(&NewItem {
                    library_id: library.id,
                    kind: ItemKind::Movie,
                    parent_id: None,
                    title: "Turns".into(),
                    year: None,
                    season_number: None,
                    episode_number: None,
                })
                .await
                .expect("item");
            ids.push(
                store
                    .upsert_file(
                        item,
                        &format!("{root}/film.mkv"),
                        100,
                        1,
                        &ProbeResult::default(),
                    )
                    .await
                    .expect("file"),
            );
        }
        assert_eq!(ids[0], ids[1], "both stores number the film alike");
        ids[0]
    }

    async fn hold_source(&self, job: &str) {
        self.raw(&format!(
            "INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,
               started_at_ms,renewed_at_ms,expires_at_ms)
             VALUES('job:{job}:1','job','{job}',1,'node-a','{{\"kind\":\"job\",\"job_kind\":\"fragment_index_build\"}}',
               '[\"source_io\"]','active',{},{},{})",
            NOW - 1_000,
            NOW - 1_000,
            NOW + 60_000
        ))
        .await;
    }

    async fn foreground_owner(&self, lease_expires_at_ms: i64) {
        self.raw(&format!(
            "INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,
               projection_json,started_at_ms,renewed_at_ms,expires_at_ms)
             VALUES('playback:viewer:1','playback','viewer',1,'node-a','{{}}','[\"source_io\"]','startup','{{}}',{},{},{lease_expires_at_ms})",
            NOW - 1_000,
            NOW - 1_000
        ))
        .await;
    }

    /// The SQLite store proposes and the statement refuses; the replica
    /// skips with `block`. Both answer `Contended`.
    async fn assert_blocked(&self, request: &ClaimJob, block: ClaimBlock) {
        let authority = self
            .sqlite
            .claim_job_attempt(request.clone())
            .await
            .expect("SQLite claim");
        assert_eq!(authority.path, ClaimPath::Proposed, "{block:?}");
        assert!(
            matches!(authority.outcome, ClaimOutcome::Contended),
            "{block:?}: CLAIM_SQL must refuse, got {:?}",
            authority.outcome
        );
        let local = self
            .replica
            .claim_job_attempt(request.clone())
            .await
            .expect("replicated claim");
        assert_eq!(local.path, ClaimPath::Skipped(block));
        assert!(matches!(local.outcome, ClaimOutcome::Contended));
    }
}

/// An embedded single voter and a SQLite store, side by side.
async fn pair(root: &Path) -> Pair {
    let _ = rustls::crypto::ring::default_provider().install_default();
    // The voter serves on these sockets rather than binding the ports again,
    // so no other socket can take either port between choosing and serving it.
    let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("owned port");
    let api = std::net::TcpListener::bind("127.0.0.1:0").expect("owned port");
    let addresses = [
        raft.local_addr().expect("listener address"),
        api.local_addr().expect("listener address"),
    ];
    let raft = Box::pin(hiqlite::start_node(NodeConfig {
        node_id: 1,
        nodes: vec![Node {
            id: 1,
            addr_raft: addresses[0].to_string(),
            addr_api: addresses[1].to_string(),
        }],
        listen_addr_api: Cow::Borrowed("127.0.0.1"),
        listen_addr_raft: Cow::Borrowed("127.0.0.1"),
        listeners: Some(hiqlite::NodeListeners { raft, api }),
        data_dir: Cow::Owned(root.join("node").to_string_lossy().into_owned()),
        filename_db: Cow::Borrowed("claim-verdict.db"),
        secret_api: "owned-claim-verdict-api".into(),
        secret_raft: "owned-claim-verdict-raft".into(),
        tls_api: None,
        tls_raft: None,
        ..plurx_core::cluster::migration::production_hiqlite_defaults_with_read_pool(1)
    }))
    .await
    .expect("start an embedded voter");
    let replica = Box::pin(HiqliteAuthStore::bootstrap(
        raft.clone(),
        "11111111-1111-4111-8111-111111111170",
        &root.join("telemetry.db"),
    ))
    .await
    .expect("replicated store");
    let path = root.join("standalone.db");
    let sqlite = SqliteStore::open(&path).expect("SQLite store");
    let db = rusqlite::Connection::open(&path).expect("SQLite raw connection");
    let pair = Pair {
        sqlite,
        db,
        raft,
        replica,
    };
    // Preserve the v1 two-slot cap: one maintenance reader plus the live-demand slot.
    pair.raw(
        "INSERT OR REPLACE INTO settings(key,value,updated_at) VALUES('jobs.source_readers_per_root','1',1)",
    )
    .await;
    pair
}

async fn shutdown(pair: Pair) {
    let Pair { raft, replica, .. } = pair;
    drop(replica);
    raft.shutdown().await.expect("drain the embedded voter");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subtitle_scan_hint_without_requests_is_empty_on_both_stores() {
    let root = tempfile::tempdir().expect("fixture directory");
    let pair = pair(root.path()).await;
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        // Outside the maintenance turn, the replica must actually prepare
        // the query against the installed source and translation views.
        let deferred = store
            .scans_behind_subtitles(&[1, 2], "node-a", 40_000)
            .await
            .expect("read scan contention");
        assert!(deferred.is_empty());
    }
    shutdown(pair).await;
}

async fn scenario(root: &Path) {
    let pair = pair(root).await;
    let fragment = JobKind::FragmentIndexBuild;
    // Clear of the film below, which is file 1.
    let holders = [pair.job(21).await, pair.job(22).await];

    // Identity and state: a stale revision.
    let job = pair.job(10).await;
    pair.assert_blocked(&claim(&job, 7, fragment), ClaimBlock::State)
        .await;

    // Kind demand: a subtitle extraction whose analysis request is missing.
    let job = pair.job(11).await;
    pair.raw(&format!(
        "UPDATE background_jobs SET kind='subtitle_extract', payload_json=json_object('kind','subtitle_extract',
           'file_id',11,'source_generation','missing-request','track',NULL,'pipeline_digest','{}')
         WHERE id='{job}'",
        "a".repeat(64)
    ))
    .await;
    pair.assert_blocked(
        &claim(&job, 0, JobKind::SubtitleExtract),
        ClaimBlock::KindDemand,
    )
    .await;

    // A live foreground owner outside its permission window.
    let job = pair.job(12).await;
    pair.foreground_owner(NOW + 60_000).await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::ForegroundWindow)
        .await;
    pair.raw("DELETE FROM source_leases WHERE owner_kind='playback'")
        .await;

    // Expired custody remains charged through the lease grace period.
    pair.foreground_owner(NOW - 1).await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::ForegroundWindow)
        .await;
    pair.raw("DELETE FROM source_leases WHERE owner_kind='playback'")
        .await;

    // Two holders fill the legacy two-slot cap (configured as 1 + live demand).
    pair.hold_source(&holders[0]).await;
    pair.hold_source(&holders[1]).await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::SourceHolders)
        .await;

    // One held maintenance reader: the second reader is reserved for live demand.
    pair.raw(&format!(
        "DELETE FROM source_leases WHERE owner_kind='job' AND work_id='{}'",
        holders[1]
    ))
    .await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::MaintenanceReader)
        .await;

    // A worker can disappear with the physical reader still charged. Its
    // lapsed lease keeps the viewer slot reserved through the grace period.
    pair.raw(&format!(
        "UPDATE source_leases SET expires_at_ms={} WHERE owner_kind='job' AND work_id='{}'",
        NOW - 1,
        holders[0]
    ))
    .await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::MaintenanceReader)
        .await;

    // Another group of background work wants the disk and had less of it.
    let film = pair.film().await;
    let turn = pair.job(film).await;
    let key: String = pair
        .db
        .query_row(
            "SELECT resource_key FROM background_job_required_resources WHERE job_id=?1 AND resource_key LIKE 'source_io:%'",
            [&turn],
            |row| row.get(0),
        )
        .expect("the film's disk");
    pair.raw("DELETE FROM source_leases WHERE owner_kind='job'")
        .await;
    pair.raw(&format!(
        "INSERT INTO reader_turn_wants VALUES('{key}','dv',{NOW})"
    ))
    .await;
    pair.raw(&format!(
        "INSERT INTO reader_turn_service VALUES('{key}','analysis',1)"
    ))
    .await;
    pair.assert_blocked(&claim(&turn, 0, fragment), ClaimBlock::Turn)
        .await;

    // Output preparation has no turns, but it leaves the disk to a read that
    // a viewer's start asked for. With a viewer of its own it does not.
    let prepare = pair.enqueue(prepare_job(film)).await;
    let prepare = claim(&prepare, 0, JobKind::TranscodePrepare);
    pair.raw("UPDATE reader_turn_wants SET grp='soundtracks'")
        .await;
    pair.assert_blocked(&prepare, ClaimBlock::Turn).await;
    pair.assert_viewer_waits(film, prepare.now_ms, false).await;
    pair.raw(&format!(
        "UPDATE background_job_waiters SET consumer_kind='playback_fragment' WHERE job_id='{}'",
        prepare.job_id
    ))
    .await;
    pair.assert_viewer_waits(film, prepare.now_ms, true).await;
    // A film on another disk is not in that viewer's way.
    let elsewhere = pair.film_under("/elsewhere").await;
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        let wanted = store
            .files_viewers_wait_for(vec![film, elsewhere], prepare.now_ms)
            .await
            .expect("viewer demand");
        assert_eq!(wanted, [film]);
    }
    for (backend, store) in [
        ("sqlite", &pair.sqlite as &dyn BackgroundJobStore),
        ("replicated", &pair.replica as &dyn BackgroundJobStore),
    ] {
        let live = store
            .claim_job_attempt(prepare.clone())
            .await
            .expect("live claim");
        assert!(
            matches!(live.outcome, ClaimOutcome::Claimed { .. }),
            "{backend}: {:?}",
            live.outcome
        );
    }
    pair.raw("DELETE FROM reader_turn_wants").await;

    // Seek-bar pictures read beside one maintenance reader. They leave as soon
    // as a viewer's job waits, so they do not hold the slot kept for it, while
    // more maintenance still counts them.
    pair.raw("DELETE FROM source_leases WHERE owner_kind='job'")
        .await;
    pair.raw(&format!(
        "INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,
           started_at_ms,renewed_at_ms,expires_at_ms)
         VALUES('lease:scrub-read:node-a:0:1','lease','scrub-read:node-a:0',1,'node-a',
           '{{\"kind\":\"read_attestation\",\"lease\":{{\"owner_node_id\":\"node-a\"}}}}','[\"source_io\"]','active',{},{},{})",
        NOW - 1_000,
        NOW - 1_000,
        NOW + 60_000
    ))
    .await;
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::MaintenanceReader)
        .await;
    pair.hold_source(&holders[0]).await;
    let watched = pair.job(23).await;
    pair.raw(&format!(
        "UPDATE background_job_waiters SET consumer_kind='playback_fragment', deadline_ms=NULL WHERE job_id='{watched}'"
    ))
    .await;
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        let admitted = store
            .claim_job_attempt(claim(&watched, 0, fragment))
            .await
            .expect("a viewer's claim");
        assert!(
            matches!(admitted.outcome, ClaimOutcome::Claimed { .. }),
            "pictures never refuse a viewer: {:?}",
            admitted.outcome
        );
    }
    // Nor does the subtitle promotion hash, which leaves the same way. A read
    // attestation a reader waits for is counted.
    pair.raw("DELETE FROM source_leases WHERE owner_kind='job'")
        .await;
    pair.hold_source(&holders[0]).await;
    let captions = pair.job(26).await;
    pair.raw(&format!(
        "UPDATE background_job_waiters SET consumer_kind='playback_fragment', deadline_ms=NULL WHERE job_id='{captions}'"
    ))
    .await;
    pair.raw(
        "UPDATE source_leases SET work_id='subtitle-read-attest:node-a:6' WHERE owner_kind='lease'",
    )
    .await;
    pair.assert_blocked(&claim(&captions, 0, fragment), ClaimBlock::SourceHolders)
        .await;
    pair.raw(&format!(
        "UPDATE source_leases SET work_id='subtitle-read-attest:node-a:{SUBTITLE_PROMOTION_SLOT}' WHERE owner_kind='lease'"
    ))
    .await;
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        let admitted = store
            .claim_job_attempt(claim(&captions, 0, fragment))
            .await
            .expect("a viewer's claim");
        assert!(
            matches!(admitted.outcome, ClaimOutcome::Claimed { .. }),
            "the hash never refuses a viewer: {:?}",
            admitted.outcome
        );
    }
    pair.raw("UPDATE source_leases SET work_id='scrub-read:node-a:0' WHERE owner_kind='lease'")
        .await;
    // Beside two viewers' jobs on a two-reader disk the pictures are the only
    // background reader, but the disk is full for more maintenance.
    pair.raw("INSERT OR REPLACE INTO settings(key,value,updated_at) VALUES('jobs.source_readers_per_root','2',1)")
        .await;
    pair.raw("DELETE FROM source_leases WHERE owner_kind='job'")
        .await;
    for file in [24, 25] {
        let live = pair.job(file).await;
        pair.raw(&format!(
            "UPDATE background_job_waiters SET consumer_kind='playback_fragment', deadline_ms=NULL WHERE job_id='{live}'"
        ))
        .await;
        pair.hold_source(&live).await;
    }
    pair.assert_blocked(&claim(&job, 0, fragment), ClaimBlock::SourceHolders)
        .await;
    pair.raw("INSERT OR REPLACE INTO settings(key,value,updated_at) VALUES('jobs.source_readers_per_root','1',1)")
        .await;
    pair.raw("DELETE FROM source_leases WHERE owner_kind='lease'")
        .await;

    // Admissible: both propose, and both win.
    pair.raw("DELETE FROM source_leases WHERE owner_kind='job'")
        .await;
    let request = claim(&job, 0, fragment);
    for (backend, store) in [
        ("sqlite", &pair.sqlite as &dyn BackgroundJobStore),
        ("replicated", &pair.replica as &dyn BackgroundJobStore),
    ] {
        let admitted = store
            .claim_job_attempt(request.clone())
            .await
            .expect("admitted claim");
        assert_eq!(admitted.path, ClaimPath::Proposed, "{backend}");
        assert!(
            matches!(admitted.outcome, ClaimOutcome::Claimed { .. }),
            "{backend}: {:?}",
            admitted.outcome
        );
        // Its own replay is the pre-read's to answer, not the verdict's.
        let replay = store
            .claim_job_attempt(request.clone())
            .await
            .expect("replayed claim");
        assert_eq!(replay.path, ClaimPath::Settled, "{backend}");
        assert!(matches!(replay.outcome, ClaimOutcome::Claimed { .. }));
    }

    shutdown(pair).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claim_verdict_skips_exactly_the_claims_the_statement_refuses() {
    let root = tempfile::tempdir().expect("fixture directory");
    tokio::time::timeout(Duration::from_secs(90), Box::pin(scenario(root.path())))
        .await
        .expect("bounded scenario");
}

/// A worker pass behind a held source slot (plan §5.3): the candidate
/// listing is assembled from the claim statement's fragments, so a deep
/// queue the statement would refuse lists nothing and the pass proposes
/// nothing; once the slot is released, one pass claims one job.
async fn blocked_queue(root: &Path) {
    // `PLURX_CLAIM_VERDICT_DEPTH` sizes the queue for a cost measurement.
    let depth: i64 = std::env::var("PLURX_CLAIM_VERDICT_DEPTH")
        .ok()
        .and_then(|depth| depth.parse().ok())
        .unwrap_or(300);
    let pair = pair(root).await;
    let fragment = JobKind::FragmentIndexBuild;
    // The holder: a claimed maintenance reader of the one source slot.
    let holder = pair.job(1).await;
    let request = claim(&holder, 0, fragment);
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        let held = store
            .claim_job_attempt(request.clone())
            .await
            .expect("holder claim");
        assert!(matches!(held.outcome, ClaimOutcome::Claimed { .. }));
    }
    let mut queued = Vec::new();
    for n in 0..depth {
        queued.push(pair.job(100 + n).await);
    }
    let query = || CandidateQuery {
        node_id: "node-a".into(),
        kinds: vec![fragment],
        after: None,
        now_ms: NOW + 1,
        limit: MAX_PAGE_SIZE,
        admissible_only: true,
    };
    for (backend, store) in [
        ("sqlite", &pair.sqlite as &dyn BackgroundJobStore),
        ("replicated", &pair.replica as &dyn BackgroundJobStore),
    ] {
        let started = std::time::Instant::now();
        let page = store.job_candidates(query()).await.expect("candidates");
        let listing = started.elapsed();
        let started = std::time::Instant::now();
        let verdict = store
            .claim_job_attempt(ClaimJob {
                now_ms: NOW + 1,
                dispatched_at_ms: NOW + 1,
                ..claim(&queued[0], 0, fragment)
            })
            .await
            .expect("blocked claim");
        let claim_cost = started.elapsed();
        eprintln!(
            "{backend}: depth {depth} behind a held slot: candidate page {listing:?} \
             ({} jobs), one claim {claim_cost:?} ({:?})",
            page.jobs.len(),
            verdict.path
        );
        let unfiltered = store
            .job_candidates(CandidateQuery {
                admissible_only: false,
                ..query()
            })
            .await
            .expect("unfiltered candidates");
        assert!(
            !unfiltered.jobs.is_empty(),
            "{backend}: a listing that did not ask still sees the blocked queue"
        );
        if backend == "sqlite" {
            // Its own authority: it lists, and its claims propose, as before.
            assert!(!page.jobs.is_empty(), "SQLite never filters");
            assert_eq!(verdict.path, ClaimPath::Proposed);
        } else {
            assert!(
                page.jobs.is_empty(),
                "{backend}: a queue the statement refuses lists no admissible candidate"
            );
        }
    }
    pair.raw(&format!(
        "DELETE FROM source_leases WHERE owner_kind='job' AND work_id='{holder}'"
    ))
    .await;
    for (backend, store) in [
        ("sqlite", &pair.sqlite as &dyn BackgroundJobStore),
        ("replicated", &pair.replica as &dyn BackgroundJobStore),
    ] {
        let started = std::time::Instant::now();
        let page = store.job_candidates(query()).await.expect("candidates");
        eprintln!(
            "{backend}: depth {depth} released: candidate page {:?} ({} jobs)",
            started.elapsed(),
            page.jobs.len()
        );
        assert!(
            !page.jobs.is_empty(),
            "{backend}: released, the queue lists again"
        );
        let first = &page.jobs[0];
        let claimed = store
            .claim_job_attempt(ClaimJob {
                now_ms: NOW + 1,
                dispatched_at_ms: NOW + 1,
                ..claim(&first.id, first.revision, fragment)
            })
            .await
            .expect("released claim");
        assert_eq!(claimed.path, ClaimPath::Proposed, "{backend}");
        assert!(
            matches!(claimed.outcome, ClaimOutcome::Claimed { .. }),
            "{backend}"
        );
        // One reader now holds the slot again: the rest list nothing.
        if backend != "sqlite" {
            let after = store.job_candidates(query()).await.expect("candidates");
            assert!(after.jobs.is_empty(), "{backend}: {}", after.jobs.len());
        }
    }
    shutdown(pair).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_behind_a_held_source_slot_lists_nothing_until_it_is_released() {
    let root = tempfile::tempdir().expect("fixture directory");
    // A deep measurement queue enqueues through the log one job at a time.
    tokio::time::timeout(
        Duration::from_secs(1_200),
        Box::pin(blocked_queue(root.path())),
    )
    .await
    .expect("bounded scenario");
}

/// A manual scan queued behind a held maintenance reader keeps its library
/// turn (adversarial review B1): the library pass's listing is unfiltered,
/// so the scan is still listed and advertised, its `dispatch_turn_ready` row
/// exists, and when the reader is released a competing maintenance claim
/// yields to it on both backends.
async fn scan_turn(root: &Path) {
    use plurx_core::domain::{LibraryKind, NewLibrary};
    use plurx_core::store::background_jobs::{EnqueueOutcome, LibraryTurnCapacity, NewLibraryWork};
    use plurx_core::store::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use plurx_core::store::LibraryStore;
    let pair = pair(root).await;
    let fragment = JobKind::FragmentIndexBuild;
    let holder = pair.job(1).await;
    let competitor = pair.job(2).await;
    let holding = claim(&holder, 0, fragment);
    let mut scans = Vec::new();
    for (backend, store, libraries) in [
        (
            "sqlite",
            &pair.sqlite as &dyn BackgroundJobStore,
            &pair.sqlite as &dyn LibraryStore,
        ),
        (
            "replicated",
            &pair.replica as &dyn BackgroundJobStore,
            &pair.replica as &dyn LibraryStore,
        ),
    ] {
        let held = store
            .claim_job_attempt(holding.clone())
            .await
            .expect("holder claim");
        assert!(
            matches!(held.outcome, ClaimOutcome::Claimed { .. }),
            "{backend}"
        );
        let library = libraries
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
                now_ms: NOW,
            })
            .await
            .expect("manual scan")
        else {
            panic!("{backend}: expected a new scan")
        };
        let listed = store
            .job_candidates(CandidateQuery {
                node_id: "node-a".into(),
                kinds: vec![JobKind::LibraryScan, JobKind::MetadataRefresh],
                after: None,
                now_ms: NOW + 1,
                limit: MAX_PAGE_SIZE,
                admissible_only: false,
            })
            .await
            .expect("library candidates");
        assert!(
            listed.jobs.iter().any(|job| job.id == job_id),
            "{backend}: the blocked scan is still listed for its turn"
        );
        assert!(
            store
                .advertise_library_turn(
                    &job_id,
                    0,
                    "node-a",
                    &library.paths,
                    LibraryTurnCapacity::Available,
                    NOW + 1,
                )
                .await
                .expect("advertise"),
            "{backend}: the turn is advertised"
        );
        scans.push((backend, job_id));
    }
    let ready = "SELECT count(*) FROM dispatch_turn_ready";
    let sqlite_ready: i64 = pair
        .db
        .query_row(ready, [], |row| row.get(0))
        .expect("SQLite ready rows");
    assert!(sqlite_ready > 0, "sqlite: the scan holds a ready turn");
    pair.raw(&format!(
        "DELETE FROM source_leases WHERE owner_kind='job' AND work_id='{holder}'"
    ))
    .await;
    for ((backend, scan), store) in scans.iter().zip([
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ]) {
        let competing = store
            .claim_job_attempt(ClaimJob {
                now_ms: NOW + 2,
                dispatched_at_ms: NOW + 2,
                ..claim(&competitor, 0, fragment)
            })
            .await
            .expect("competing claim");
        assert!(
            matches!(competing.outcome, ClaimOutcome::Contended),
            "{backend}: maintenance yields to the advertised scan: {competing:?}"
        );
        let scanned = store
            .claim_job_attempt(ClaimJob {
                now_ms: NOW + 3,
                dispatched_at_ms: NOW + 3,
                ..claim(scan, 0, JobKind::LibraryScan)
            })
            .await
            .expect("scan claim");
        assert!(
            matches!(scanned.outcome, ClaimOutcome::Claimed { .. }),
            "{backend}: the scan takes its turn: {scanned:?}"
        );
    }
    shutdown(pair).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_behind_a_held_reader_keeps_its_turn_and_wins_the_freed_slot() {
    let root = tempfile::tempdir().expect("fixture directory");
    tokio::time::timeout(Duration::from_secs(120), Box::pin(scan_turn(root.path())))
        .await
        .expect("bounded scenario");
}

/// One of a file's index builds: the same bytes, another pipeline.
fn index_variant(file_id: i64, variant: char, source: char) -> EnqueueJob {
    let mut job = fragment_job(file_id);
    let JobPayload::FragmentIndexBuild {
        source_sha256,
        cache_key,
        pipeline_digest,
        ..
    } = &mut job.payload
    else {
        unreachable!("fragment_job builds an index");
    };
    *source_sha256 = source.to_string().repeat(64);
    *cache_key = format!("{source}{variant}").repeat(32);
    *pipeline_digest = variant.to_string().repeat(64);
    job.dedupe_key = format!("fragment:{file_id}:{source}{variant}");
    job
}

/// `job` claimed by one process on both stores, or refused by both.
async fn claimed_on_both(pair: &Pair, request: &ClaimJob) -> Vec<bool> {
    let mut claimed = Vec::new();
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        let attempt = store
            .claim_job_attempt(request.clone())
            .await
            .expect("claim");
        claimed.push(matches!(attempt.outcome, ClaimOutcome::Claimed { .. }));
    }
    claimed
}

async fn running_token(store: &dyn BackgroundJobStore, job: &str) -> JobToken {
    store
        .background_job(job)
        .await
        .expect("read")
        .expect("job")
        .token
        .expect("running job")
}

/// Put running `job` back in the queue on both stores, an hour from now.
async fn yield_on_both(pair: &Pair, job: &str) {
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        store
            .settle_job(SettleJob {
                token: running_token(store, job).await,
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: NOW + 3_600_000,
                },
                now_ms: NOW,
            })
            .await
            .expect("yield");
    }
}

async fn one_reader_per_file(root: &Path) {
    let pair = pair(root).await;
    let fragment = JobKind::FragmentIndexBuild;
    let film = pair.film().await;
    let lead = pair.enqueue(index_variant(film, 'a', 'd')).await;
    let sibling = pair.enqueue(index_variant(film, 'b', 'd')).await;
    let last = pair.enqueue(index_variant(film, 'c', 'd')).await;
    let spare = pair.enqueue(index_variant(film, 'f', 'd')).await;
    let replaced = pair.enqueue(index_variant(film, 'a', 'e')).await;

    let boots = ["boot-a", "boot-b", "boot-c"].map(|name| (name, uuid::Uuid::new_v4().to_string()));
    let from = |job: &str, node: &str, boot: &str| ClaimJob {
        node_id: node.into(),
        boot_id: boots
            .iter()
            .find(|(name, _)| *name == boot)
            .map(|(_, id)| id.clone())
            .expect("a named boot"),
        ..claim(job, 0, fragment)
    };
    assert_eq!(
        claimed_on_both(&pair, &from(&lead, "node-b", "boot-b")).await,
        [true, true]
    );

    // Another node, and another process on the lead's node, leave the file's
    // other builds to the pass that is reading it.
    pair.assert_blocked(&from(&sibling, "node-a", "boot-a"), ClaimBlock::SameFile)
        .await;
    pair.assert_blocked(&from(&sibling, "node-b", "boot-c"), ClaimBlock::SameFile)
        .await;
    // Other bytes under the same file row are another read: only the reader
    // limit stands in their way.
    pair.assert_blocked(
        &from(&replaced, "node-a", "boot-a"),
        ClaimBlock::MaintenanceReader,
    )
    .await;

    // A worker looking for something to claim is not offered them, and they
    // ask for no reader; the lead's pass still finds them.
    let listed = |admissible_only| CandidateQuery {
        node_id: "node-a".into(),
        kinds: vec![fragment],
        after: None,
        now_ms: NOW,
        limit: MAX_PAGE_SIZE,
        admissible_only,
    };
    let ids = |page: plurx_core::store::background_jobs::CandidatePage| {
        page.jobs.into_iter().map(|job| job.id).collect::<Vec<_>>()
    };
    pair.raw("UPDATE settings SET value='4' WHERE key='jobs.source_readers_per_root'")
        .await;
    let offered = ids(pair
        .replica
        .job_candidates(listed(true))
        .await
        .expect("admissible listing"));
    assert_eq!(offered, std::slice::from_ref(&replaced));
    let queued = ids(pair
        .replica
        .job_candidates(listed(false))
        .await
        .expect("listing"));
    assert!(queued.contains(&sibling) && queued.contains(&last));
    pair.raw("UPDATE settings SET value='1' WHERE key='jobs.source_readers_per_root'")
        .await;
    let wants = || -> i64 {
        pair.db
            .query_row("SELECT COUNT(*) FROM reader_turn_wants", [], |row| {
                row.get(0)
            })
            .expect("wants")
    };
    pair.sqlite
        .want_reader_for_jobs(std::slice::from_ref(&sibling), "node-a", NOW)
        .await
        .expect("ask for a held build");
    assert_eq!(wants(), 0, "a held build asks for no reader");
    pair.sqlite
        .want_reader_for_jobs(std::slice::from_ref(&replaced), "node-a", NOW)
        .await
        .expect("ask for other bytes");
    assert!(wants() > 0, "other bytes ask for one");
    pair.raw("DELETE FROM reader_turn_wants").await;

    // The process that read the file claims the next build before it settles
    // the one it runs, though the disk's one maintenance reader is taken.
    assert_eq!(
        claimed_on_both(&pair, &from(&sibling, "node-b", "boot-b")).await,
        [true, true]
    );
    // Both are charged until the lead, whose read is over, gives its reader
    // back. Then a viewer's build of another read has the spare one again.
    pair.raw(&format!(
        "UPDATE background_job_waiters SET consumer_kind='playback_fragment', deadline_ms=NULL WHERE job_id='{replaced}'"
    ))
    .await;
    let viewer = from(&replaced, "node-a", "boot-a");
    pair.assert_blocked(&viewer, ClaimBlock::SourceHolders)
        .await;
    for store in [
        &pair.sqlite as &dyn BackgroundJobStore,
        &pair.replica as &dyn BackgroundJobStore,
    ] {
        assert!(store
            .pause_background_source(running_token(store, &lead).await, NOW)
            .await
            .expect("give the lead's reader back"));
    }
    assert_eq!(claimed_on_both(&pair, &viewer).await, [true, true]);
    yield_on_both(&pair, &replaced).await;
    yield_on_both(&pair, &lead).await;
    // The lead is gone and its sibling still holds the file.
    pair.assert_blocked(&from(&last, "node-a", "boot-a"), ClaimBlock::SameFile)
        .await;

    // The hold is the running build's lease: a process that died with it lets
    // the file go. Its reader stays charged through the lease's grace.
    let later = NOW + 30_001;
    pair.assert_blocked(
        &ClaimJob {
            now_ms: later,
            dispatched_at_ms: later,
            ..from(&last, "node-a", "boot-a")
        },
        ClaimBlock::MaintenanceReader,
    )
    .await;

    // A viewer waiting for one of the builds is never held.
    pair.raw(&format!(
        "UPDATE background_job_waiters SET consumer_kind='playback_fragment', deadline_ms=NULL WHERE job_id='{last}'"
    ))
    .await;
    assert_eq!(
        claimed_on_both(&pair, &from(&last, "node-a", "boot-a")).await,
        [true, true]
    );

    // Past every lease and its grace, any node may read the file again.
    let free = NOW + 90_001;
    assert_eq!(
        claimed_on_both(
            &pair,
            &ClaimJob {
                now_ms: free,
                dispatched_at_ms: free,
                ..from(&spare, "node-c", "boot-c")
            }
        )
        .await,
        [true, true]
    );
    shutdown(pair).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_process_reads_a_file_for_all_its_index_builds() {
    let root = tempfile::tempdir().expect("fixture directory");
    Box::pin(one_reader_per_file(root.path())).await;
}

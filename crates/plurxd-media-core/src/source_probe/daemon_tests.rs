use super::*;
pub(crate) use crate::test_tempdir;
use plurx_core::store::{SqliteStore, Store};

pub async fn probe_capacity_refusal_preserves_a_nonfinal_candidate_cursor<A>(
    app: impl FnOnce(&Path, Arc<dyn Store>, &str) -> (ProbeDeps, A),
) {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    use plurx_core::store::background_jobs::{EnqueueJob, JobRequest};
    use plurx_core::store::background_jobs_probe::{generation, ProbeCoordinator};
    let dir = test_tempdir().expect("scratch");
    let root = dir.path();
    let (state, _app) = app(
        root,
        Arc::new(SqliteStore::open_in_memory().expect("store")),
        "test-node",
    );
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "probes".into(),
            kind: LibraryKind::Movies,
            paths: vec![root.to_path_buf()],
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
            title: "candidate".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file = state
        .store
        .upsert_file(
            item,
            &root.join("movie.mkv").to_string_lossy(),
            100,
            1,
            &Default::default(),
        )
        .await
        .expect("file");
    let now = now_ms();
    let plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) = state
        .store
        .acquire_lease("repair:probe", "test-node", now, now + 60_000)
        .await
        .expect("coordinator")
    else {
        panic!("lease");
    };
    let coordinator = ProbeCoordinator::from_lease(&lease);
    let plurx_core::cluster::coordination::LeaseClaim::Acquired(scan_lease) = state
        .store
        .acquire_lease(
            &format!("scan:library:{}", library.id),
            "test-node",
            now,
            now + 60_000,
        )
        .await
        .expect("scan coordinator")
    else {
        panic!("lease");
    };
    let scan_coordinator = ProbeCoordinator::from_lease(&scan_lease);
    let digest = "a".repeat(64);
    for index in 0..200 {
        let coordinator = if index < 100 {
            &coordinator
        } else {
            &scan_coordinator
        };
        let id = uuid::Uuid::new_v4().to_string();
        let outcome = state
            .store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::MediaProbe {
                    file_id: file,
                    source_generation: generation(file, 100, 1, coordinator, &digest),
                    source_size: 100,
                    source_mtime: 1,
                    probe_digest: digest.clone(),
                    coordinator: coordinator.clone(),
                },
                dedupe_key: format!("candidate:{index}"),
                priority: 1,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "candidate".into(),
                    request_id: id.clone(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "probe".into(),
                    consumer_ref: id,
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        assert!(matches!(
            outcome,
            plurx_core::store::background_jobs::EnqueueOutcome::Accepted { .. }
        ));
    }
    let query = CandidateQuery {
        node_id: state.node_id.clone(),
        kinds: vec![JobKind::MediaProbe],
        after: None,
        now_ms: now_ms(),
        limit: 32,
        admissible_only: false,
    };
    let first = state
        .store
        .job_candidates(query.clone())
        .await
        .expect("first page");
    let mut cursor = first.next;
    assert!(cursor.is_some());
    let next_query = CandidateQuery {
        after: cursor.clone(),
        limit: 128,
        ..query
    };
    let expected = state
        .store
        .job_candidates(next_query.clone())
        .await
        .expect("second page");
    assert!(expected.next.is_some(), "tested page is nonfinal");
    let before = serde_json::to_value(&cursor).expect("cursor");
    #[cfg(not(target_os = "linux"))]
    let admission = state.transcode.admit_fragment(1).await.expect("busy slot");
    #[cfg(target_os = "linux")]
    let admission = {
        state
            .store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
            .await
            .expect("larger software pool");
        let admission = Arc::new(
            state
                .transcode
                .admit_leaf_media_probe()
                .await
                .expect("idle leaf probe"),
        );
        let original = crate::fragment_admission::OriginalDisposableSourceRead::register(admission)
            .expect("original leaf");
        let (pool, heavy) = state.transcode.original_legacy_drain_counts();
        assert_eq!(pool.software_used, 1);
        assert!(heavy);
        let permits = state.transcode.admissions();
        let mut live = permits
            .software_pool()
            .queue_for_capacity(crate::admission::demand_purpose::TEST);
        live.mark_capacity_blocked();
        assert!(matches!(
            live.request_disposable_background_yield(),
            crate::admission::BackgroundYield::Requested
        ));
        assert!(original.cancellation().is_cancelled());
        drop(live);
        assert!(state.transcode.original_legacy_drain_counts().1);
        original
    };
    assert!(
        !pass(&state, "boot", &mut cursor, &CancellationToken::new())
            .await
            .expect("refused")
    );
    assert_eq!(serde_json::to_value(&cursor).expect("cursor"), before);
    assert!(state
        .store
        .job_attempts(&expected.jobs[0].id)
        .await
        .expect("attempts")
        .is_empty());
    drop(admission);
    let resumed = state
        .store
        .job_candidates(CandidateQuery {
            after: cursor,
            ..next_query
        })
        .await
        .expect("resume");
    assert_eq!(resumed.jobs[0].id, expected.jobs[0].id);
    #[cfg(not(target_os = "linux"))]
    assert!(state.transcode.admit_fragment(1).await.is_some());
    #[cfg(target_os = "linux")]
    {
        state
            .store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "0")
            .await
            .expect("administrator zero software pool");
        assert_eq!(state.transcode.software_budget().await, 0);
        let fallback = state
            .transcode
            .admit_leaf_media_probe()
            .await
            .expect("idle single-job fallback preserved");
        assert_eq!(fallback.claimed(), (0, 1));
    }
}

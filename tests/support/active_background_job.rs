//! Durable job fixture shared by private unit-test mounts.

use super::{claim_with_resolution, ActiveBackgroundJob};
use plurx_core::cluster::coordination::{ClusterJobAuthority, UnclusteredJobAuthority};
use plurx_core::error::StoreError;
use plurx_core::store::background_jobs::{ClaimJob, EnqueueJob, JobKind, JobPayload, JobRequest};
use plurx_core::store::{SqliteStore, Store};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

pub(crate) fn unix_ms() -> Result<i64, StoreError> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| StoreError::Task(format!("background clock precedes epoch: {error}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|_| StoreError::Task("background clock overflow".into()))
}

pub(crate) async fn active() -> (Arc<dyn Store>, String, ActiveBackgroundJob) {
    active_with_deadline(None).await
}

pub(crate) async fn active_with_deadline(
    local_deadline: Option<Duration>,
) -> (Arc<dyn Store>, String, ActiveBackgroundJob) {
    active_with_authority(local_deadline, Arc::new(UnclusteredJobAuthority)).await
}

pub(crate) async fn active_with_authority(
    local_deadline: Option<Duration>,
    authority: Arc<dyn ClusterJobAuthority>,
) -> (Arc<dyn Store>, String, ActiveBackgroundJob) {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let (id, active) = claimed_on(Arc::clone(&store), local_deadline, authority).await;
    (store, id, active)
}

async fn claimed_on(
    store: Arc<dyn Store>,
    local_deadline: Option<Duration>,
    authority: Arc<dyn ClusterJobAuthority>,
) -> (String, ActiveBackgroundJob) {
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "worker fault fixture".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec!["/worker-fault".into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "worker fault fixture".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = store
        .upsert_file(item, "/worker-fault/movie.mkv", 100, 1, &Default::default())
        .await
        .expect("file");
    let cache_key = plurx_core::store::cluster_fragment_index_key(
        file_id,
        100,
        1,
        &"d".repeat(64),
        &"a".repeat(64),
    )
    .expect("key");
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = unix_ms().expect("clock");
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id,
                source_generation: "source:1".into(),
                source_size: 100,
                source_mtime: 1,
                source_sha256: "d".repeat(64),
                cache_key,
                pipeline_digest: "a".repeat(64),
            },
            dedupe_key: "fragment:1".into(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "test:worker".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: "1".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let candidate = store.background_job(&id).await.expect("read").expect("job");
    let (job, deadline) = claim_with_resolution(
        store.as_ref(),
        &candidate,
        ClaimJob {
            job_id: id.clone(),
            expected_revision: 0,
            node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        },
    )
    .await
    .expect("claim")
    .expect("owned");
    let active = ActiveBackgroundJob::start(
        Arc::clone(&store),
        authority,
        job.token.expect("token"),
        local_deadline.map_or(deadline, |duration| Instant::now() + duration),
        JobKind::FragmentIndexBuild,
    )
    .await
    .expect("start");
    (id, active)
}

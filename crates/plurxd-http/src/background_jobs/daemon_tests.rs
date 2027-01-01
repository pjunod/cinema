//! Exercises the real fragment pipeline and child collector with a durable job.

pub(crate) use super::test_support::active;
#[cfg(unix)]
use super::test_support::active_with_deadline;
use super::test_support::unix_ms;
use super::{fragment_siblings, FragmentCompatibility};
use plurx_core::cluster::coordination::{ClusterJobAuthority, UnclusteredJobAuthority};
use plurx_core::store::background_jobs::{EnqueueJob, JobKind, JobPayload, JobRequest, JobState};
use plurx_core::store::{SqliteStore, Store};
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;

/// Co-claim (shared-read §5.5): the lead's queued siblings — same file,
/// same attested source, a pipeline of the file — are claimed under fences
/// of their own; another file's build, a pipeline the caller did not ask
/// for, and a sibling already claimed are left alone.
#[tokio::test]
async fn sibling_builds_of_the_same_source_are_found_and_claimed_by_their_own_fences() {
    use plurx_core::domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    use plurx_core::store::NewClusterFragmentIndexJob;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    // One maintenance reader for the /media root beside the live slot.
    store
        .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
        .await
        .expect("one root reader");
    let library = store
        .create_library(&NewLibrary {
            name: "co-claim".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/media".into()],
            anime: false,
        })
        .await
        .expect("library");
    let mut files = Vec::new();
    for title in ["lead", "other"] {
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: title.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let id = store
            .upsert_file(
                item,
                &format!("/media/{title}.mkv"),
                4_096,
                100,
                &ProbeResult {
                    video_codec: Some("hevc".into()),
                    duration_ms: Some(1_000),
                    hdr: Some("dolby_vision".into()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        level: Some(6),
                        bl_compat_id: Some(6),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        in_band_only: false,
                    },
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        files.push(store.get_file(id).await.expect("read").expect("file"));
    }
    let engine = "cd".repeat(32);
    let source = "ab".repeat(32);
    let now = unix_ms().expect("clock");
    let worker = crate::job_manager::FragmentPipeline {
        engine_sha256: &engine,
        have_dovi: true,
        convert_dolby_vision: true,
    };
    let mut keys = Vec::new();
    for file in &files {
        let identities = crate::job_manager::fragment_index_video_identity_options(
            store.as_ref(),
            file,
            true,
            true,
        )
        .await
        .expect("identities");
        assert_eq!(identities.len(), 3);
        let mut file_keys = Vec::new();
        for (video, _) in identities {
            let pipeline = crate::fragment_index_cluster::pipeline_digest(file, &engine, video);
            let cache_key = plurx_core::store::cluster_fragment_index_key(
                file.id, file.size, file.mtime, &source, &pipeline,
            )
            .expect("key");
            assert!(store
                .enqueue_cluster_fragment_index(&NewClusterFragmentIndexJob {
                    cache_key: cache_key.clone(),
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source.clone(),
                    pipeline_sha256: pipeline.clone(),
                    priority: "normal".into(),
                    trigger: "background".into(),
                    target_node_id: "node-a".into(),
                    not_before_ms: now,
                    created_at_ms: now,
                })
                .await
                .expect("enqueue"));
            file_keys.push((cache_key, pipeline));
        }
        keys.push(file_keys);
    }
    let lead = store
        .cluster_fragment_index_job(&keys[0][0].0, "node-a")
        .await
        .expect("read")
        .expect("lead job");
    let authority: Arc<dyn ClusterJobAuthority> = Arc::new(UnclusteredJobAuthority);
    // Every enqueued build is a candidate this worker can execute.
    let page = store
        .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
            node_id: "node-a".into(),
            kinds: vec![JobKind::FragmentIndexBuild],
            after: None,
            now_ms: unix_ms().expect("clock"),
            limit: plurx_core::store::background_jobs::MAX_PAGE_SIZE,
            admissible_only: false,
        })
        .await
        .expect("candidates");
    assert_eq!(page.jobs.len(), 6, "every enqueued build is a candidate");
    for candidate in &page.jobs {
        let JobPayload::FragmentIndexBuild {
            file_id,
            pipeline_digest,
            ..
        } = candidate.supported_payload().expect("payload")
        else {
            panic!("fragment build");
        };
        let file = files
            .iter()
            .find(|file| file.id == file_id)
            .expect("file fixture");
        assert!(worker
            .supports_pipeline(store.as_ref(), file, &pipeline_digest)
            .await
            .expect("compatible"));
    }
    assert!(authority.may_execute_job(JobKind::FragmentIndexBuild).await);
    // Only the converted identity is asked for: the preserved one stays.
    // Pipelines name the recipe, not the file, so the other file's
    // converted build has the same pipeline and must still be left alone.
    assert_eq!(keys[0][2].1, keys[1][2].1);
    let asked = vec![keys[0][2].1.clone()];
    // A look claims nothing.
    let queued = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "node-a",
        &lead,
        &asked,
        &[],
        &worker,
        false,
    )
    .await
    .expect("look");
    assert_eq!(
        queued
            .iter()
            .map(|(job, active)| (job.cache_key.clone(), active.is_some()))
            .collect::<Vec<_>>(),
        [(keys[0][2].0.clone(), false)],
        "only the lead file's asked-for sibling, unclaimed"
    );
    let claimed = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "node-a",
        &lead,
        &asked,
        &[],
        &worker,
        true,
    )
    .await
    .expect("co-claim");
    assert_eq!(
        claimed
            .iter()
            .map(|(job, _)| job.cache_key.clone())
            .collect::<Vec<_>>(),
        [keys[0][2].0.clone()],
        "only the lead file's asked-for sibling"
    );
    // While that build runs, another node is refused the preserved sibling,
    // and this process may claim it beside its own: the read is over, so the
    // worker claims each sibling before it settles the one before.
    let preserved = [keys[0][1].1.clone()];
    let elsewhere = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "node-b",
        &lead,
        &preserved,
        &[],
        &worker,
        true,
    )
    .await
    .expect("claim elsewhere");
    assert!(
        elsewhere.is_empty(),
        "another node was let in to read the file again"
    );
    let beside = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "node-a",
        &lead,
        &preserved,
        &[],
        &worker,
        true,
    )
    .await
    .expect("claim beside");
    assert_eq!(
        beside
            .iter()
            .map(|(job, _)| job.cache_key.clone())
            .collect::<Vec<_>>(),
        [keys[0][1].0.clone()],
        "the pass keeps the file until its last sibling is published"
    );
    // Claimed once: a second walk finds nothing left to take.
    let again = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "node-a",
        &lead,
        &asked,
        &[],
        &worker,
        true,
    )
    .await
    .expect("co-claim again");
    assert!(again.is_empty());
    for (_, active) in claimed.into_iter().chain(beside) {
        active.expect("claimed").finish().await;
    }
}

/// A conservative confirmed deadline is valid even while the durable row
/// remains live. Exercise the production heartbeat and child collection,
/// with no manual cancellation and no test-only heartbeat implementation.
#[cfg(unix)]
#[tokio::test]
async fn background_jobs_lease_expiry_reaps_child_before_releasing_capacity() {
    let (store, id, active) = active_with_deadline(Some(Duration::from_secs(2))).await;
    let fence = active.fence();
    let directory = tempfile::tempdir().expect("directory");
    let marker = directory.path().join("child.pid");
    let capacity = Arc::new(tokio::sync::Semaphore::new(1));
    let permit = Arc::clone(&capacity).acquire_owned().await.expect("permit");
    let mut command = tokio::process::Command::new("sh");
    command
        .args(["-c", "echo $$ > \"$1\"; exec sleep 60", "lease-expiry-test"])
        .arg(&marker);
    let cancellation = fence.loss_token();
    let child = tokio::spawn(async move {
        let result = crate::ffmpeg::bounded_command_output_cancellable(
            command,
            Duration::from_secs(60),
            1024,
            "lease expiry regression",
            Some(&cancellation),
            crate::process_control::ChildWork::background("lease expiry regression"),
        )
        .await;
        // The child collector above has killed and awaited the process.
        active.finish().await;
        drop(permit);
        result
    });
    let pid = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(text) = tokio::fs::read_to_string(&marker).await {
                if let Ok(pid) = text.trim().parse::<i32>() {
                    break pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child starts before the confirmed lease expires");
    assert_eq!(capacity.available_permits(), 0);
    assert!(!fence.loss_token().is_cancelled());
    let result = tokio::time::timeout(Duration::from_secs(5), child)
        .await
        .expect("lease loss returns capacity within playback budget")
        .expect("worker");
    assert!(result.is_err());
    assert!(fence.loss_token().is_cancelled());
    assert!(fence.snapshot().await.is_none());
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "child must be reaped before capacity is released"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    assert_eq!(capacity.available_permits(), 1);
    let job = store.background_job(&id).await.expect("read").expect("job");
    assert_eq!(job.state, JobState::Queued);
    assert_eq!(
        job.failed_attempts, 0,
        "confirmed local expiry is an uncharged yield after join"
    );
    assert!(job.token.is_none());
}

#[tokio::test]
async fn background_jobs_incompatible_pipeline_leaves_work_for_compatible_worker() {
    let (store, _, active) = active().await;
    let token = active.fence().snapshot().await.expect("current token");
    active.finish().await;
    let original = store
        .background_job(&token.job_id)
        .await
        .expect("read")
        .expect("original");
    let lead = plurx_core::store::background_jobs_fragment_admission::projection(&original, None)
        .expect("lead job");
    let mut request = original.supported_payload().expect("payload");
    let JobPayload::FragmentIndexBuild {
        file_id,
        ref mut pipeline_digest,
        ref mut cache_key,
        ..
    } = request
    else {
        panic!("fragment");
    };
    let file = store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    let video = crate::fragindex::video_identities(&file, None, false, false)[0];
    *pipeline_digest =
        crate::fragment_index_cluster::pipeline_digest(&file, &"a".repeat(64), video);
    *cache_key = plurx_core::store::cluster_fragment_index_key(
        file_id,
        file.size,
        file.mtime,
        &"d".repeat(64),
        pipeline_digest,
    )
    .expect("key");
    let pipelines = [pipeline_digest.clone()];
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = unix_ms().expect("clock");
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: request,
            dedupe_key: format!("fragment:{id}"),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "test:heterogeneous".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: id.clone(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue shared work");
    let incompatible = crate::job_manager::FragmentPipeline {
        engine_sha256: &"b".repeat(64),
        have_dovi: false,
        convert_dolby_vision: false,
    };
    let authority: Arc<dyn ClusterJobAuthority> = Arc::new(UnclusteredJobAuthority);
    let rejected = fragment_siblings(
        Arc::clone(&store),
        Arc::clone(&authority),
        "incompatible-peer",
        &lead,
        &pipelines,
        &[],
        &incompatible,
        true,
    )
    .await
    .expect("incompatible peer");
    assert!(rejected.is_empty());
    let unclaimed = store
        .background_job(&id)
        .await
        .expect("read")
        .expect("shared job");
    assert_eq!(unclaimed.state, JobState::Queued);
    assert_eq!(unclaimed.fence, 0);
    assert_eq!(unclaimed.failed_attempts, 0);
    let compatible = crate::job_manager::FragmentPipeline {
        engine_sha256: &"a".repeat(64),
        have_dovi: false,
        convert_dolby_vision: false,
    };
    let mut claimed = fragment_siblings(
        Arc::clone(&store),
        authority,
        "compatible-peer",
        &lead,
        &pipelines,
        &[],
        &compatible,
        true,
    )
    .await
    .expect("compatible peer");
    assert_eq!(claimed.len(), 1);
    let (_, active) = claimed.pop().expect("original request");
    let active = active.expect("claim under its fence");
    assert_eq!(
        active
            .fence()
            .snapshot()
            .await
            .expect("current token")
            .job_id,
        id
    );
    active.finish().await;
}

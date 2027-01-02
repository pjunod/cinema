//! Reader turns (`docs/server/READER-TURNS-BUILD.md`), on both backends:
//! kinds of background work share the readers of a full disk.
use super::{for_each_backend, seed_file, set_storage_domains};
use plurx_core::domain::PretranscodeRequirements;
use plurx_core::store::analysis_coordination::{
    AnalysisCoordinationClaim, AnalysisCoordinationSource, AnalysisPhysicalPhase,
};
use plurx_core::store::background_jobs::*;
use plurx_core::store::background_jobs_resources::StorageDomainMapping;
use plurx_core::store::reader_turns::{AnalysisClaimant, SLICE_MS, WANT_MS, WANT_REFRESH_MS};
use plurx_core::store::{AnalysisClaimMode, AnalysisViewerInterest, NewAnalysisRequest, Store};
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::sync::Arc;

const NODE: &str = "node-a";
const START: i64 = 1_000_000;

/// A Dolby Vision film on a disk of its own that allows one background reader.
async fn film(store: &Arc<dyn Store>, disk: &str) -> i64 {
    let (_, file_id) = seed_file(store, disk).await;
    let file = store.get_file(file_id).await.expect("file").expect("file");
    super::dv_title_jobs::reprobe(store, &file).await;
    let item = store
        .get_item(file.item_id)
        .await
        .expect("item")
        .expect("item");
    let mut mappings = store.storage_domains().await.expect("mappings");
    mappings.push(StorageDomainMapping {
        library_id: item.library_id,
        root_path: format!("/{disk}"),
        domain_id: disk.into(),
    });
    assert!(set_storage_domains(store.as_ref(), mappings, 1_000)
        .await
        .expect("mapping"));
    store
        .put_setting(&format!("jobs.domain_source_readers.{disk}"), "1")
        .await
        .expect("one reader");
    file_id
}

/// One queued job of each group that takes turns.
async fn queue(store: &dyn Store, kind: JobKind, file_id: i64, not_before_ms: i64) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let payload = match kind {
        JobKind::FragmentIndexBuild => JobPayload::FragmentIndexBuild {
            file_id,
            source_generation: format!("source:{id}"),
            source_size: 10_000,
            source_mtime: 1,
            // Bytes of its own: builds of the same ones wait for one read.
            source_sha256: format!("{:x}", sha2::Sha256::digest(id.as_bytes())),
            cache_key: "c".repeat(64),
            pipeline_digest: "a".repeat(64),
        },
        JobKind::DvLevelsScan => JobPayload::DvLevelsScan {
            file_id,
            source_size: 10_000,
            source_mtime: 1,
        },
        JobKind::AudioPacketPrepare => JobPayload::AudioPacketPrepare {
            file_id,
            source_size: 10_000,
            source_mtime: 1,
            source_object_version: "1:2".into(),
            demand_key: format!("{:x}", sha2::Sha256::digest(id.as_bytes())),
            contract: "{}".into(),
            target_node_id: NODE.into(),
        },
        JobKind::TranscodePrepare => JobPayload::TranscodePrepare {
            file_id,
            source_generation: format!("source:{file_id}"),
            source_size: 10_000,
            source_mtime: 1,
            recipe_key: format!("{:x}", sha2::Sha256::digest(id.as_bytes())),
            target_height: 720,
            policy_generation: "policy:1".into(),
            requirements: PretranscodeRequirements {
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
        other => panic!("{other:?} is not in this test"),
    };
    let target_node_id = payload.target_node_id().map(str::to_owned);
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload,
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms,
            now_ms: START,
            request: JobRequest {
                scope: "reader-turns".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: id.clone(),
                target_node_id,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    assert!(
        matches!(outcome, EnqueueOutcome::Accepted { .. }),
        "{kind:?}: {outcome:?}"
    );
    id
}

/// The claimed job's token, or `None` for a refused claim.
async fn claim(store: &dyn Store, id: &str, now_ms: i64) -> Option<JobToken> {
    let job = store
        .background_job(id)
        .await
        .expect("lookup")
        .expect("job");
    match store
        .claim_job(ClaimJob {
            job_id: id.into(),
            expected_revision: job.revision,
            node_id: NODE.into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: job.supported_payload().expect("payload").kind(),
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("claim")
    {
        ClaimOutcome::Claimed { job } => Some(job.token.expect("token")),
        ClaimOutcome::Contended => None,
        other => panic!("unexpected claim {other:?}"),
    }
}

async fn renew(store: &dyn Store, token: JobToken, now_ms: i64) -> JobToken {
    match store
        .renew_jobs(RenewJobs {
            tokens: vec![token],
            now_ms,
        })
        .await
        .expect("renew")
        .pop()
    {
        Some(RenewOutcome::Renewed { token }) => token,
        other => panic!("renewal {other:?}"),
    }
}

async fn release(store: &dyn Store, token: JobToken, now_ms: i64) {
    store
        .settle_job(SettleJob {
            token,
            settlement: JobSettlement::Yield {
                error_code: None,
                checkpoint: None,
                not_before_ms: now_ms + 100_000_000,
            },
            now_ms,
        })
        .await
        .expect("settle");
}

async fn want(store: &dyn Store, id: &str, now_ms: i64) -> bool {
    store
        .want_reader_for_jobs(&[id.to_owned()], NODE, now_ms)
        .await
        .expect("want")
}

#[tokio::test]
async fn kinds_of_background_work_take_turns_at_a_full_disk_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "turns-disk").await;
        let elsewhere = film(&store, "turns-elsewhere").await;
        let store = store.as_ref();
        let running = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let next = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let far = queue(store, JobKind::DvLevelsScan, elsewhere, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let later = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let not_due = queue(store, JobKind::FragmentIndexBuild, disk, i64::MAX / 2).await;

        assert!(
            !want(store, &index, START).await,
            "{backend}: a free reader needs no want"
        );
        let mut token = claim(store, &running, START).await.expect("first reader");
        assert!(
            !want(store, &not_due, START).await,
            "{backend}: work that is not due reserves nothing"
        );
        let waiting = |now_ms: i64| async move {
            store
                .jobs_waiting_for_reader(
                    JobKind::FragmentIndexBuild,
                    NODE,
                    now_ms,
                    &BTreeMap::new(),
                )
                .await
                .expect("waiting jobs")
                .into_iter()
                .map(|wait| wait.job.id)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(
            waiting(START).await,
            std::collections::BTreeSet::from([index.clone(), later.clone()]),
            "{backend}: due builds on the full disk"
        );
        assert!(want(store, &index, START).await, "{backend}");
        assert!(
            waiting(START).await.is_empty(),
            "{backend}: a fresh want ends the search"
        );
        assert!(
            !want(store, &later, START + WANT_REFRESH_MS - 1).await,
            "{backend}: a group writes a fresh want once"
        );

        // The reader is held for a whole slice while an index build waits.
        let mut now = START;
        while now < START + SLICE_MS {
            assert!(
                !store
                    .reader_turn_is_over(&running, now)
                    .await
                    .expect("slice"),
                "{backend}: {now}"
            );
            now += WANT_REFRESH_MS;
            assert!(want(store, &index, now).await, "{backend}: {now}");
            token = renew(store, token, now).await;
        }
        assert!(
            store
                .reader_turn_is_over(&running, now)
                .await
                .expect("slice"),
            "{backend}: the slice is used up"
        );
        release(store, token, now).await;

        assert!(
            claim(store, &next, now + 1).await.is_none(),
            "{backend}: the group that just read waits its turn"
        );
        assert!(
            claim(store, &far, now + 1).await.is_some(),
            "{backend}: another disk has turns of its own"
        );
        let token = claim(store, &index, now + 1)
            .await
            .unwrap_or_else(|| panic!("{backend}: the waiting group's turn"));
        assert!(want(store, &next, now + 1).await, "{backend}");
        let token = renew(store, token, now + 20_001).await;
        assert!(
            want(store, &later, now + 20_001).await,
            "{backend}: more index work waits"
        );
        release(store, token, now + 20_001).await;
        assert!(
            claim(store, &next, now + 20_002).await.is_none(),
            "{backend}: twenty seconds do not repay twenty minutes"
        );
        // The index worker went away: the reader is not kept for it.
        assert!(
            claim(store, &next, now + 20_000 + WANT_MS).await.is_none(),
            "{backend}: the want still counts"
        );
        assert!(
            claim(store, &next, now + 20_001 + WANT_MS).await.is_some(),
            "{backend}: a want lapses"
        );
    })
    .await;
}

/// A page of waiting jobs is bounded, so a caller that can make none of its
/// jobs has to reach the ones behind it: the page starts where the caller
/// says and goes round, and leaves no queued job out for good.
#[tokio::test]
async fn a_search_for_a_waiting_job_reaches_the_whole_queue_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "waiting-pages").await;
        let store = store.as_ref();
        let running = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let mut builds = Vec::new();
        for _ in 0..WAITING_JOBS_PER_KEY + 3 {
            builds.push(queue(store, JobKind::FragmentIndexBuild, disk, START).await);
        }
        // All were queued at one time, so their ids order them.
        builds.sort_unstable();
        claim(store, &running, START).await.expect("reader");
        let page = |from: Option<String>| async move {
            let rows = store
                .jobs_waiting_for_reader(JobKind::FragmentIndexBuild, NODE, START, &BTreeMap::new())
                .await
                .expect("first page");
            let keys = rows.iter().map(|row| row.key.clone());
            let after = keys
                .filter_map(|key| {
                    let id = from.clone()?;
                    Some((
                        key,
                        ReaderWaitCursor {
                            created_at_ms: START,
                            id,
                        },
                    ))
                })
                .collect::<BTreeMap<_, _>>();
            let rows = store
                .jobs_waiting_for_reader(JobKind::FragmentIndexBuild, NODE, START, &after)
                .await
                .expect("page");
            let key = rows.first().expect("rows").key.clone();
            rows.into_iter()
                .filter(|row| row.key == key)
                .map(|row| row.job.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            page(None).await,
            builds[..WAITING_JOBS_PER_KEY],
            "{backend}: the oldest first"
        );
        let last = WAITING_JOBS_PER_KEY - 1;
        let mut round = builds[last..].to_vec();
        round.extend_from_slice(&builds[..WAITING_JOBS_PER_KEY - round.len()]);
        assert_eq!(
            page(Some(builds[last].clone())).await,
            round,
            "{backend}: from the cursor, then round"
        );
    })
    .await;
}

/// Soundtrack checks ask under a group that is never charged: they get the
/// next reader, one at a time, and leave the other groups' turns as they were.
#[tokio::test]
async fn a_soundtrack_check_gets_a_turn_at_a_full_disk_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "soundtrack-turns").await;
        let store = store.as_ref();
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let more_levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let check = queue(store, JobKind::AudioPacketPrepare, disk, START).await;
        let next_check = queue(store, JobKind::AudioPacketPrepare, disk, START).await;
        let not_due = queue(store, JobKind::AudioPacketPrepare, disk, i64::MAX / 2).await;
        let waiting = |now_ms: i64| async move {
            store
                .jobs_waiting_for_reader(
                    JobKind::AudioPacketPrepare,
                    NODE,
                    now_ms,
                    &BTreeMap::new(),
                )
                .await
                .expect("waiting checks")
                .into_iter()
                .map(|wait| wait.job.id)
                .collect::<std::collections::BTreeSet<_>>()
        };

        assert!(waiting(START).await.is_empty(), "{backend}: a free reader");
        assert!(
            !want(store, &check, START).await,
            "{backend}: a free reader"
        );

        // Dolby Vision has read for 40 s more than the index builds.
        let mut token = claim(store, &levels, START).await.expect("reader");
        let mut now = START;
        for _ in 0..2 {
            assert!(want(store, &index, now).await, "{backend}");
            now += 20_000;
            token = renew(store, token, now).await;
        }
        assert_eq!(
            waiting(now).await,
            std::collections::BTreeSet::from([check.clone(), next_check.clone()]),
            "{backend}: due checks on the full disk"
        );
        assert!(!want(store, &not_due, now).await, "{backend}: not due");
        assert!(want(store, &check, now).await, "{backend}");
        assert!(!want(store, &next_check, now).await, "{backend}: once");
        release(store, token, now).await;

        assert!(
            claim(store, &more_levels, now + 1).await.is_none(),
            "{backend}: the group that just read waits"
        );
        // The check joined level with the index builds, which have not read:
        // it does not go before them, and one build puts them behind it.
        let build = claim(store, &index, now + 1)
            .await
            .unwrap_or_else(|| panic!("{backend}: the builds keep their turn"));
        let later_build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        release(store, build, now + 2).await;
        assert!(
            claim(store, &later_build, now + 3).await.is_none(),
            "{backend}: the check's turn"
        );
        let token = claim(store, &check, now + 3)
            .await
            .unwrap_or_else(|| panic!("{backend}: the waiting check"));

        // While a check reads, the next one asks for nothing, so its group
        // no longer holds the others back when the reader frees.
        let mut token = token;
        for _ in 0..3 {
            now += WANT_REFRESH_MS;
            token = renew(store, token, now).await;
            assert!(want(store, &later_build, now).await, "{backend}: {now}");
            assert!(want(store, &more_levels, now).await, "{backend}: {now}");
        }
        assert!(
            !want(store, &next_check, now).await,
            "{backend}: one check at a time"
        );
        release(store, token, now).await;
        assert!(
            claim(store, &more_levels, now + 1).await.is_none(),
            "{backend}: Dolby Vision still owes the index builds their turn"
        );
        let mut token = claim(store, &later_build, now + 1)
            .await
            .unwrap_or_else(|| panic!("{backend}: a charged group after a check"));

        // The next check waits again, and its want is refreshed for as long
        // as the holder reads. It must stay ahead of the holder.
        for _ in 0..6 {
            now += 20_000;
            token = renew(store, token, now).await;
            assert!(want(store, &next_check, now).await, "{backend}: {now}");
        }
        release(store, token, now).await;
        let last_build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        assert!(
            claim(store, &last_build, now + 1).await.is_none(),
            "{backend}: a refreshed want keeps its place"
        );
        assert!(
            claim(store, &next_check, now + 1).await.is_some(),
            "{backend}: the next check"
        );
    })
    .await;
}

/// A check that starts to wait is level with the least-served waiting group,
/// not owed everything that was read before it came.
#[tokio::test]
async fn a_soundtrack_check_is_not_owed_the_past_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "soundtrack-level").await;
        let store = store.as_ref();
        let build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let next_build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let next_levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let check = queue(store, JobKind::AudioPacketPrepare, disk, START).await;
        let mut now = START;
        // The builds read for 20 s and Dolby Vision then for 60 s.
        for (running, waiting, turns) in [(&build, &next_levels, 1), (&levels, &next_build, 3)] {
            let mut token = claim(store, running, now).await.expect("reader");
            for _ in 0..turns {
                assert!(want(store, waiting, now).await, "{backend}: {now}");
                now += WANT_REFRESH_MS;
                token = renew(store, token, now).await;
            }
            if turns == 3 {
                assert!(want(store, &check, now).await, "{backend}");
                assert!(want(store, waiting, now).await, "{backend}");
            }
            release(store, token, now).await;
            now += 1;
        }
        assert!(
            claim(store, &next_levels, now).await.is_none(),
            "{backend}: Dolby Vision read more than both"
        );
        assert!(
            claim(store, &next_build, now).await.is_some(),
            "{backend}: the check does not go before the builds for what they read earlier"
        );
    })
    .await;
}

#[tokio::test]
async fn analysis_requests_take_turns_and_a_viewer_does_not_wait_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "request-turns").await;
        let elsewhere = film(&store, "request-elsewhere").await;
        let store = store.as_ref();
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let second = queue(store, JobKind::DvLevelsScan, elsewhere, START).await;
        let request = |name: &str, file_id: i64| NewAnalysisRequest {
            request_id: name.into(),
            file_id,
            source_size: 10_000,
            source_mtime: 1,
            component: "fragment_index".into(),
            pipeline_version: "b".repeat(64),
            video_identity: String::new(),
            requested_generation: name.into(),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: NODE.into(),
            not_before_ms: START,
            created_at_ms: START,
        };
        store
            .enqueue_analysis_request(&request("turn-elsewhere", elsewhere))
            .await
            .expect("request on the second disk");
        let request = store
            .enqueue_analysis_request(&request("turn-request", disk))
            .await
            .expect("request");
        let _second = claim(store, &second, START).await.expect("second disk");
        let claimant = |now_ms: i64, pipeline: &str| AnalysisClaimant {
            node_id: NODE.into(),
            pipeline_version: Some(pipeline.repeat(64)),
            targeted_only: false,
            cross_node: false,
            excluded_video_identities: Vec::new(),
            mode: AnalysisClaimMode::All,
            now_ms,
        };
        let token = claim(store, &index, START).await.expect("reader");
        assert!(
            !store
                .want_reader_for_analysis(claimant(START, "c"))
                .await
                .expect("want"),
            "{backend}: a node that cannot run the request does not ask"
        );
        assert!(
            store
                .want_reader_for_analysis(claimant(START, "b"))
                .await
                .expect("want"),
            "{backend}"
        );
        assert!(
            !store
                .want_reader_for_analysis(claimant(START, "b"))
                .await
                .expect("want"),
            "{backend}: one pass asks on every full disk"
        );
        assert!(want(store, &levels, START).await, "{backend}");
        let token = renew(store, token, START + 20_000).await;
        release(store, token, START + 20_000).await;

        let now = START + 20_001;
        assert!(
            store
                .claim_analysis_request(NODE, now, now + 30_000)
                .await
                .expect("claim")
                .is_none(),
            "{backend}: requests share the turn of the index builds"
        );
        assert!(store
            .join_analysis_viewer(AnalysisViewerInterest {
                analysis_request_id: request.request_id.clone(),
                requested_generation: request.requested_generation.clone(),
                pipeline_version: request.pipeline_version.clone(),
                video_identity: request.video_identity.clone(),
                target_node_id: request.target_node_id.clone(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: 1,
                },
                playback_id: "turn-viewer".into(),
                now_ms: now,
            })
            .await
            .expect("viewer"));
        assert!(
            store
                .claim_analysis_request(NODE, now + 1, now + 30_001)
                .await
                .expect("claim")
                .is_some(),
            "{backend}: a viewer does not wait for background turns"
        );
    })
    .await;
}

/// The copy index a viewer's play asked `node` for, claimed by its worker.
async fn played(
    store: &dyn Store,
    file_id: i64,
    node: &str,
) -> (AnalysisCoordinationClaim, AnalysisCoordinationSource) {
    let file = store.get_file(file_id).await.expect("file").expect("file");
    let source = AnalysisCoordinationSource {
        file_id,
        source_size: file.size,
        source_mtime: file.mtime,
        origin_node_id: node.into(),
        object_version: "object-version-1".into(),
        video_identity: "0123456789abcdef".into(),
        contract_version: 1,
        requested_generation: uuid::Uuid::new_v4().to_string(),
    };
    let request_id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue_analysis_request(&NewAnalysisRequest {
            request_id: request_id.clone(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "fragment_index".into(),
            pipeline_version: source.pipeline_marker(),
            video_identity: source.video_marker(),
            requested_generation: source.requested_generation.clone(),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: node.into(),
            not_before_ms: START,
            created_at_ms: START,
        })
        .await
        .expect("request");
    store
        .establish_analysis_coordination(&request_id, source.clone(), START)
        .await
        .expect("establish")
        .expect("role");
    let claim = store
        .claim_analysis_coordination(
            &request_id,
            source.clone(),
            node,
            0,
            START,
            START + 100_000_000,
        )
        .await
        .expect("claim")
        .expect("coordinator");
    (claim, source)
}

async fn begin(
    store: &dyn Store,
    (claim, source): &(AnalysisCoordinationClaim, AnalysisCoordinationSource),
    now_ms: i64,
) -> Option<AnalysisPhysicalPhase> {
    store
        .begin_analysis_source_phase(claim.clone(), source.clone(), 0, now_ms)
        .await
        .expect("begin")
}

async fn ask(
    store: &dyn Store,
    (claim, _): &(AnalysisCoordinationClaim, AnalysisCoordinationSource),
    now_ms: i64,
) -> bool {
    store
        .want_reader_for_analysis_coordination(claim.clone(), now_ms)
        .await
        .expect("ask")
}

/// Production, 2026-12-26: indexes that plays asked for were refused up to
/// 3,944 times in 31 hours while the disk's one reader went from preparation
/// to subtitles to Dolby Vision.
#[tokio::test]
async fn a_plays_copy_index_gets_the_next_reader_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "played-turns").await;
        let store = store.as_ref();
        let output = queue(store, JobKind::TranscodePrepare, disk, START).await;
        let more_output = queue(store, JobKind::TranscodePrepare, disk, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let more_levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let play = played(store, disk, NODE).await;
        let other_play = played(store, disk, "node-b").await;

        assert!(!ask(store, &play, START).await, "{backend}: a free reader");
        let token = claim(store, &output, START).await.expect("reader");
        assert!(begin(store, &play, START).await.is_none(), "{backend}");
        assert!(ask(store, &play, START).await, "{backend}");
        assert!(!ask(store, &other_play, START).await, "{backend}: once");
        release(store, token, START + 1).await;

        // Preparation never asks and is never charged, so only this keeps
        // one preparation from following another for ever.
        assert!(
            claim(store, &more_output, START + 2).await.is_none(),
            "{backend}: preparation gives way to the play's index"
        );
        // Dolby Vision has waited as long. It goes first at most once.
        let mut token = claim(store, &levels, START + 2).await.expect("level");
        let mut now = START + 2;
        for _ in 0..3 {
            now += WANT_REFRESH_MS;
            assert!(ask(store, &play, now).await, "{backend}: {now}");
            assert!(want(store, &index, now).await, "{backend}: {now}");
            token = renew(store, token, now).await;
        }
        release(store, token, now).await;
        assert!(
            claim(store, &more_levels, now + 1).await.is_none(),
            "{backend}: the group that just read waits"
        );
        assert!(
            claim(store, &more_output, now + 1).await.is_none(),
            "{backend}: preparation still waits"
        );
        let phase = begin(store, &play, now + 1)
            .await
            .unwrap_or_else(|| panic!("{backend}: the play's index has the reader"));

        // The read used up its want, and while it reads the next play asks
        // for nothing, so even a short read leaves preparation free to go on.
        now += 1_000;
        assert!(
            !ask(store, &other_play, now).await,
            "{backend}: one at a time"
        );
        assert!(store
            .finish_analysis_source_phase(phase)
            .await
            .expect("end"));
        assert!(
            claim(store, &more_output, now + 1).await.is_some(),
            "{backend}: preparation goes on"
        );
    })
    .await;
}

/// The lease of a play's index is charged to the analysis group. That must
/// neither cost a play that waited its turn, nor let one play's index follow
/// another past the groups that wait.
#[tokio::test]
async fn plays_indexes_do_not_follow_one_another_past_waiting_work_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "played-in-a-row").await;
        let store = store.as_ref();
        let build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let first = played(store, disk, NODE).await;
        let second = played(store, disk, "node-b").await;

        // Index builds read for a minute while Dolby Vision waits.
        let mut token = claim(store, &build, START).await.expect("reader");
        let mut now = START;
        for _ in 0..3 {
            assert!(want(store, &levels, now).await, "{backend}: {now}");
            now += WANT_REFRESH_MS;
            token = renew(store, token, now).await;
        }
        assert!(want(store, &levels, now).await, "{backend}");
        release(store, token, now).await;
        assert!(
            begin(store, &first, now + 1).await.is_none(),
            "{backend}: a free reader kept for Dolby Vision"
        );
        let token = claim(store, &levels, now + 2).await.expect("its turn");
        // The play joins level with what Dolby Vision had read before this.
        assert!(ask(store, &first, now + 3).await, "{backend}");
        now += WANT_REFRESH_MS + 3;
        let token = renew(store, token, now).await;
        let more_levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let more_builds = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        assert!(want(store, &more_builds, now).await, "{backend}");
        assert!(want(store, &more_levels, now).await, "{backend}");
        release(store, token, now).await;
        // Dolby Vision waits and has read less than the index builds, so the
        // analysis group's own turn would refuse this.
        assert!(
            claim(store, &more_builds, now + 1).await.is_none(),
            "{backend}: the builds were charged more"
        );
        let phase = begin(store, &first, now + 1).await;
        assert!(phase.is_some(), "{backend}: the play that waited");

        // The next play did not wait in turn, and analysis was just served.
        // A short read must not leave its want behind to let that play in.
        now += 1_000;
        assert!(store
            .finish_analysis_source_phase(phase.expect("phase"))
            .await
            .expect("end"));
        assert!(
            begin(store, &second, now + 1).await.is_none(),
            "{backend}: Dolby Vision is owed the reader"
        );
        assert!(
            claim(store, &more_levels, now + 1).await.is_some(),
            "{backend}: and gets it"
        );
    })
    .await;
}

/// The worker of a play's index renews its claim, and the lease of its read.
async fn renew_play(
    store: &dyn Store,
    (claim, _): &(AnalysisCoordinationClaim, AnalysisCoordinationSource),
    now_ms: i64,
) {
    assert!(store
        .renew_analysis_coordination(claim, now_ms, now_ms + 100_000_000)
        .await
        .expect("renew"));
}

/// Production, 2026-12-28: plays' indexes held the disk's one reader in 114 of
/// 180 samples. The time was charged to ordinary index builds, which finished
/// twice while 1,156 waited.
#[tokio::test]
async fn an_index_build_does_not_pay_for_a_plays_index_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "played-charge").await;
        let store = store.as_ref();
        let build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let levels = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let first = played(store, disk, NODE).await;
        let second = played(store, disk, "node-b").await;

        let phase = begin(store, &first, START).await.expect("a free reader");
        let mut now = START;
        for _ in 0..3 {
            assert!(want(store, &build, now).await, "{backend}: {now}");
            assert!(want(store, &levels, now).await, "{backend}: {now}");
            now += WANT_REFRESH_MS;
            renew_play(store, &first, now).await;
        }
        assert!(want(store, &levels, now).await, "{backend}");
        assert!(store
            .finish_analysis_source_phase(phase)
            .await
            .expect("end"));

        assert!(
            begin(store, &second, now + 1).await.is_none(),
            "{backend}: the next play waits for what the first one read"
        );
        // Dolby Vision has read nothing, so a build charged for the play
        // would be refused here.
        assert!(
            claim(store, &build, now + 1).await.is_some(),
            "{backend}: the build was not charged for the play"
        );
    })
    .await;
}

/// The triggers charge a lease only while another group than its own waits,
/// and to them a play's index and a build are one group. With only builds
/// waiting, plays would be free and follow one another for ever.
#[tokio::test]
async fn plays_give_way_when_only_index_builds_wait_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "played-builds").await;
        let store = store.as_ref();
        let build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let more_builds = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let output = queue(store, JobKind::TranscodePrepare, disk, START).await;
        let first = played(store, disk, NODE).await;
        let second = played(store, disk, "node-b").await;

        let phase = begin(store, &first, START).await.expect("a free reader");
        let mut now = START;
        for _ in 0..3 {
            assert!(want(store, &build, now).await, "{backend}: {now}");
            now += WANT_REFRESH_MS;
            renew_play(store, &first, now).await;
        }
        assert!(want(store, &build, now).await, "{backend}");
        assert!(store
            .finish_analysis_source_phase(phase)
            .await
            .expect("end"));

        // The next play asks while the reader is kept for the builds. Asking
        // must not wipe out what the first one read.
        assert!(begin(store, &second, now + 1).await.is_none(), "{backend}");
        assert!(ask(store, &second, now + 1).await, "{backend}: it asks");
        assert!(
            begin(store, &second, now + 2).await.is_none(),
            "{backend}: its group read last"
        );
        let token = claim(store, &output, now + 2).await.unwrap_or_else(|| {
            panic!("{backend}: preparation waits only for a play whose turn it is")
        });
        release(store, token, now + 2).await;
        let token = claim(store, &build, now + 3).await.expect("the build");

        // Once the builds have read as much, it is the play's turn.
        let mut token = token;
        for _ in 0..4 {
            now += WANT_REFRESH_MS;
            ask(store, &second, now).await;
            token = renew(store, token, now).await;
        }
        assert!(want(store, &more_builds, now).await, "{backend}");
        release(store, token, now).await;
        assert!(
            claim(store, &more_builds, now + 1).await.is_none(),
            "{backend}: the builds read last"
        );
        assert!(
            begin(store, &second, now + 1).await.is_some(),
            "{backend}: the play's turn"
        );
    })
    .await;
}

/// A play's index gives its reader up after its slice, and only when another
/// group is due it.
#[tokio::test]
async fn a_plays_index_stops_after_its_slice_when_others_wait_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "played-slice").await;
        let store = store.as_ref();
        let build = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let play = played(store, disk, NODE).await;
        let phase = begin(store, &play, START).await.expect("a free reader");
        let over = |at| {
            let phase = phase.clone();
            async move {
                store
                    .analysis_phase_turn_is_over(&phase, at)
                    .await
                    .expect("turn")
            }
        };
        let end = START + SLICE_MS;
        assert!(!over(end).await, "{backend}: nobody waits");
        assert!(want(store, &build, end - 60_000 + 1).await, "{backend}");
        renew_play(store, &play, end - 1).await;
        assert!(want(store, &build, end - 1).await, "{backend}");
        assert!(!over(end - 1).await, "{backend}: within its slice");
        assert!(over(end).await, "{backend}: the build's turn");
        assert!(
            !over(end + 120_000).await,
            "{backend}: the build stopped asking"
        );
    })
    .await;
}

/// A job that paused for a viewer gave its reader up. It asks for it back
/// often, so without a turn it would always beat a queued job of another kind.
#[tokio::test]
async fn a_paused_job_waits_its_turn_to_go_on_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "paused-turns").await;
        let store = store.as_ref();
        let scan = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let next_scan = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let later = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let pause = |token: &JobToken, now_ms: i64| {
            let token = token.clone();
            async move {
                assert!(store
                    .pause_background_source(token, now_ms)
                    .await
                    .expect("pause"));
            }
        };
        let resume = |token: &JobToken, now_ms: i64| {
            let token = token.clone();
            async move {
                store
                    .resume_background_source(token, now_ms)
                    .await
                    .expect("resume")
            }
        };

        let mut now = START;
        let scanning = claim(store, &scan, now).await.expect("reader");
        assert!(want(store, &index, now).await, "{backend}");
        now += 20_000;
        let mut scanning = renew(store, scanning, now).await;
        pause(&scanning, now).await;
        let mut building = claim(store, &index, now + 1).await.expect("its turn");

        assert!(!resume(&scanning, now + 2).await, "{backend}: taken");
        assert!(
            !want(store, &next_scan, now + 2).await,
            "{backend}: the paused job already asked for its group"
        );
        for _ in 0..3 {
            now += 20_000;
            scanning = renew(store, scanning, now).await;
            assert!(!resume(&scanning, now).await, "{backend}: taken");
            building = renew(store, building, now).await;
        }
        assert!(want(store, &later, now).await, "{backend}: more index work");
        release(store, building, now).await;
        assert!(
            claim(store, &later, now + 1).await.is_none(),
            "{backend}: a reader taken while a paused job waits is charged"
        );
        assert!(resume(&scanning, now + 1).await, "{backend}: its turn");
        assert!(
            resume(&scanning, now + 2).await,
            "{backend}: a lost answer can be asked again"
        );

        // Reading on, the scan's group is soon the one charged more.
        for _ in 0..4 {
            now += 20_000;
            assert!(want(store, &later, now).await, "{backend}");
            scanning = renew(store, scanning, now).await;
        }
        let wanted_at = now;
        pause(&scanning, now + 1).await;
        assert!(
            !resume(&scanning, now + 2).await,
            "{backend}: the reader is free, but it is the index build's turn"
        );
        // The index worker went away: the reader is not kept for it.
        while now < wanted_at + WANT_MS - 20_000 {
            now += 20_000;
            scanning = renew(store, scanning, now).await;
            assert!(!resume(&scanning, now).await, "{backend}: {now}");
        }
        assert!(
            resume(&scanning, wanted_at + WANT_MS).await,
            "{backend}: a want lapses"
        );
    })
    .await;
}

/// A soundtrack check asks for a reader even while another job holds the slot
/// it needs. When that is a paused job, the two must not wait for each other.
#[tokio::test]
async fn a_paused_job_does_not_wait_for_a_soundtrack_check_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "paused-soundtrack").await;
        let store = store.as_ref();
        let scan = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let next = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let check = queue(store, JobKind::AudioPacketPrepare, disk, START).await;
        let token = claim(store, &scan, START).await.expect("reader");
        assert!(want(store, &check, START).await, "{backend}");
        let token = renew(store, token, START + 20_000).await;
        let now = START + 20_001;
        assert!(store
            .pause_background_source(token.clone(), now)
            .await
            .expect("pause"));
        assert!(
            claim(store, &next, now + 1).await.is_none(),
            "{backend}: a new job leaves the check its turn"
        );
        assert!(
            store
                .resume_background_source(token, now + 2)
                .await
                .expect("resume"),
            "{backend}: the paused job may hold the slot the check waits for"
        );
    })
    .await;
}

/// A play's copy index asks in the soundtrack checks' group but needs only the
/// reader, so a paused job must not take that from it.
#[tokio::test]
async fn a_paused_job_waits_for_a_plays_copy_index_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "paused-played").await;
        let store = store.as_ref();
        let resume = |token: &JobToken, now_ms: i64| {
            let token = token.clone();
            async move {
                store
                    .resume_background_source(token, now_ms)
                    .await
                    .expect("resume")
            }
        };
        let scan = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let play = played(store, disk, NODE).await;
        let token = claim(store, &scan, START).await.expect("reader");
        assert!(ask(store, &play, START).await, "{backend}");
        let mut now = START + 20_000;
        let mut token = renew(store, token, now).await;
        assert!(ask(store, &play, now).await, "{backend}");
        assert!(store
            .pause_background_source(token.clone(), now)
            .await
            .expect("pause"));
        assert!(!resume(&token, now + 1).await, "{backend}: the play's turn");
        let phase = begin(store, &play, now + 2).await.expect("its turn");
        assert!(!resume(&token, now + 3).await, "{backend}: taken");
        assert!(store
            .finish_analysis_source_phase(phase)
            .await
            .expect("end"));
        assert!(resume(&token, now + 4).await, "{backend}: one read later");

        // The play has a second read to do.
        assert!(ask(store, &play, now + 5).await, "{backend}");
        now += 20_000;
        token = renew(store, token, now).await;
        assert!(store
            .pause_background_source(token.clone(), now)
            .await
            .expect("pause"));
        assert!(!resume(&token, now + 1).await, "{backend}: its turn again");

        // Between two attempts its request is queued, and it still waits.
        let request = store
            .analysis_request(&play.0.request_id)
            .await
            .expect("read")
            .expect("request");
        assert!(store
            .retry_analysis_request(&request, "copy_index_busy", now + 2, now + 5_000, false)
            .await
            .expect("retry"));
        assert!(
            !resume(&token, now + 3).await,
            "{backend}: between attempts"
        );

        // The play's node goes away while an index build reads. A soundtrack
        // check keeps their group's want alive, and it is no reason to wait.
        let check = queue(store, JobKind::AudioPacketPrepare, disk, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let mut building = claim(store, &index, now + 4).await.expect("least served");
        let gone = now + 2;
        while now < gone + WANT_MS {
            now += 20_000;
            token = renew(store, token, now).await;
            building = renew(store, building, now).await;
            assert!(want(store, &check, now).await, "{backend}: {now}");
        }
        release(store, building, now).await;
        assert!(
            resume(&token, now + 1).await,
            "{backend}: only a check asks"
        );
    })
    .await;
}

/// The lease of a paused job is not renewed as a reader, so without a charge
/// at the pause, work that pauses more often than it renews reads for free.
#[tokio::test]
async fn a_read_that_ends_in_a_pause_is_charged_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let disk = film(&store, "paused-charge").await;
        let store = store.as_ref();
        let scan = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let next = queue(store, JobKind::DvLevelsScan, disk, START).await;
        let index = queue(store, JobKind::FragmentIndexBuild, disk, START).await;
        let token = claim(store, &scan, START).await.expect("reader");
        assert!(want(store, &index, START).await, "{backend}");
        // Nine seconds of reading, and never a renewal.
        let now = START + 9_000;
        assert!(store
            .pause_background_source(token.clone(), now)
            .await
            .expect("pause"));
        assert!(
            claim(store, &next, now + 1).await.is_none(),
            "{backend}: the group read and was charged"
        );
        assert!(
            !store
                .resume_background_source(token, now + 2)
                .await
                .expect("resume"),
            "{backend}: so it is the index build's turn"
        );
        assert!(claim(store, &index, now + 3).await.is_some(), "{backend}");
    })
    .await;
}

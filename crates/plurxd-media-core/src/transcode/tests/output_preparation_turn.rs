//! A queued output preparation waits its turn on the one heavy lane.
//!
//! A playback asked for each of these rows. The claim used to try the lane
//! once and give up, while every maintenance job retook it the moment the
//! last one let go, so with any maintenance queued the rows were never
//! claimed.
use std::sync::atomic::{AtomicBool, Ordering};
use std::{collections::BTreeMap, future::Future, sync::Arc, task::Poll, time::Duration};

use plurx_core::store::background_jobs::{CancelJob, JobKind, JobState};
use plurx_core::store::Store;
use plurx_core::transcode::{EncoderCaps, Pipeline};

use crate::background_jobs::{claim_pretranscode, PreparationClaim, PreparationPass};
use crate::transcode::TranscodeManager;
use crate::vodserve::copy_preparation_fixture::{
    d2_job_state, d2_queue_copy_row, d2_queue_encoded_row_sized, d2_store_with_file,
    CopyPreparationAuthority,
};

const NODE: &str = "test-local";
const OUTPUTS: &[JobKind] = &[JobKind::CopyOutputPrepare, JobKind::EncodedOutputPrepare];
const LANES: &[JobKind] = &[
    JobKind::TranscodePrepare,
    JobKind::CopyOutputPrepare,
    JobKind::EncodedOutputPrepare,
];

fn node(store: &Arc<dyn Store>, base: &std::path::Path) -> TranscodeManager {
    TranscodeManager::new(
        Arc::clone(store),
        base.join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_encoder_override(Some("software".into()))
    .with_decoders(vec!["hevc".into()])
    .with_cache(base.join("cache"), "turn-test".into(), NODE.into())
}

async fn claim(
    store: &Arc<dyn Store>,
    manager: &TranscodeManager,
    kinds: &[JobKind],
    output_capacity: i64,
    pass: &mut PreparationPass,
) -> Option<PreparationClaim<crate::transcode::PretranscodeFence>> {
    let mut capabilities = manager.pretranscode_capabilities();
    capabilities.scratch_bytes = i64::MAX;
    claim_pretranscode(
        Arc::clone(store),
        Arc::new(CopyPreparationAuthority),
        manager,
        NODE,
        kinds,
        &capabilities,
        i64::MAX,
        output_capacity,
        &[],
        pass,
    )
    .await
    .expect("claim pass")
}

/// Poll the claim until it waits in the lane's queue.
async fn wait_in_lane<T>(claim: &mut (impl Future<Output = T> + Unpin), waiting: &AtomicBool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !waiting.load(Ordering::Acquire) {
            tokio::select! {
                biased;
                _ = &mut *claim => panic!("the claim ended while the lane was held"),
                () = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
    })
    .await
    .expect("the claim reaches the lane");
}

/// Regression: with maintenance queued, a copy or encoded preparation was
/// never claimed. The backlog here retakes the lane with a try the moment it
/// lets go, as each maintenance job does; the row is claimed at the first
/// release, with the backlog still waiting.
#[tokio::test]
async fn queued_outputs_are_claimed_through_a_large_maintenance_backlog() {
    const BACKLOG: usize = 1_000;
    for encoded in [false, true] {
        let (store, file, base) = d2_store_with_file().await;
        let manager = node(&store, base.path());
        let row = if encoded {
            d2_queue_encoded_row_sized(&store, &file, NODE, "turn", file.size, 64 << 20).await
        } else {
            d2_queue_copy_row(&store, &file, NODE, "turn").await
        };
        let backlog = std::cell::Cell::new(BACKLOG);
        let first = manager.admit_fragment(1).await.expect("maintenance runs");
        let maintenance = async {
            let mut running = Some(first);
            while backlog.get() > 0 {
                if running.is_some() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    backlog.set(backlog.get() - 1);
                }
                drop(running.take());
                running = manager.admit_fragment(1).await;
                if running.is_none() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };
        let mut pass = PreparationPass::default();
        let claimed = tokio::select! {
            claimed = claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass) => claimed,
            () = maintenance => panic!("the whole backlog ran before the queued output"),
        };
        match claimed {
            Some(PreparationClaim::Copy(job, active, _turn)) if !encoded => {
                assert_eq!(job.id, row);
                active.finish().await;
            }
            Some(PreparationClaim::Encoded(job, active, _turn)) if encoded => {
                assert_eq!(job.id, row);
                active.finish().await;
            }
            _ => panic!(
                "the queued output is claimed; left behind: {:?}",
                pass.refusals
            ),
        }
        assert!(
            backlog.get() > BACKLOG - 50,
            "claimed only after {} maintenance jobs",
            BACKLOG - backlog.get()
        );
    }
}

/// The wait asks nothing of the running job, and a manual scan, queued later,
/// still goes first.
#[tokio::test]
async fn a_waiting_output_neither_stops_the_running_job_nor_passes_a_manual_scan() {
    let (store, file, base) = d2_store_with_file().await;
    let manager = node(&store, base.path());
    let row = d2_queue_copy_row(&store, &file, NODE, "polite").await;
    let running = manager.admit_fragment(1).await.expect("maintenance runs");
    let mut pass = PreparationPass::default();
    let in_lane = Arc::clone(&pass.waiting);
    let mut waiting = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
    wait_in_lane(&mut waiting, &in_lane).await;
    assert!(
        manager.fragment_worker_idle(&running),
        "the running job keeps the lane"
    );
    let mut scan = Box::pin(manager.admit_interactive_library());
    std::future::poll_fn(|cx| {
        assert!(scan.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(running);
    let scan = tokio::select! {
        biased;
        _ = &mut waiting => panic!("the output went before the manual scan"),
        scan = scan => scan.expect("the manual scan takes the turn"),
    };
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
    drop(scan);
    match waiting.await {
        Some(PreparationClaim::Copy(job, active, _turn)) => {
            assert_eq!(job.id, row);
            active.finish().await;
        }
        _ => panic!("the output takes the turn after the scan"),
    }
}

#[tokio::test]
async fn a_row_cancelled_while_it_waits_is_not_claimed() {
    let (store, file, base) = d2_store_with_file().await;
    let manager = node(&store, base.path());
    let row = d2_queue_copy_row(&store, &file, NODE, "cancelled").await;
    let running = manager.admit_fragment(1).await.expect("maintenance runs");
    let mut pass = PreparationPass::default();
    let in_lane = Arc::clone(&pass.waiting);
    let mut waiting = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
    wait_in_lane(&mut waiting, &in_lane).await;
    store
        .cancel_job(CancelJob {
            job_id: row.clone(),
            now_ms: crate::media_sessions::unix_ms(),
        })
        .await
        .expect("cancel");
    drop(running);
    assert!(waiting.await.is_none());
    assert_eq!(
        pass.refusals,
        BTreeMap::from([("settled_while_waiting", 1)])
    );
    assert_eq!(d2_job_state(&store, &row).await, JobState::Cancelled);
    assert!(
        !manager.background_worker_in_use(),
        "the turn is given back"
    );
}

#[tokio::test]
async fn a_viewer_waiting_at_the_turn_leaves_the_row_queued() {
    for encoded in [false, true] {
        let (store, file, base) = d2_store_with_file().await;
        let manager = node(&store, base.path());
        let row = if encoded {
            d2_queue_encoded_row_sized(&store, &file, NODE, "viewer", file.size, 64 << 20).await
        } else {
            d2_queue_copy_row(&store, &file, NODE, "viewer").await
        };
        let running = manager.admit_fragment(1).await.expect("maintenance runs");
        let mut pass = PreparationPass::default();
        let in_lane = Arc::clone(&pass.waiting);
        let mut waiting = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
        wait_in_lane(&mut waiting, &in_lane).await;
        let viewer = manager.admissions.wait_for_slot();
        drop(running);
        assert!(waiting.await.is_none(), "a viewer comes first");
        assert_eq!(pass.refusals, BTreeMap::from([("lane_turn_refused", 1)]));
        assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
        assert!(
            !manager.background_worker_in_use(),
            "the turn is given back"
        );
        drop(viewer);
        assert!(manager.admit_fragment(1).await.is_some());
    }
}

/// Seek bar pictures of an opened film hold one thread beside the lane. They
/// leave for an output whose turn came; it is not refused because of them.
#[tokio::test]
async fn pictures_beside_the_lane_leave_for_an_output_at_its_turn() {
    for encoded in [false, true] {
        let (store, file, base) = d2_store_with_file().await;
        let manager = node(&store, base.path());
        if encoded {
            d2_queue_encoded_row_sized(&store, &file, NODE, "aside", file.size, 64 << 20).await;
        } else {
            d2_queue_copy_row(&store, &file, NODE, "aside").await;
        }
        let lane = manager.background_heavy_gate();
        let job = lane.acquire_owned().await.expect("the lane");
        let pictures = manager
            .admit_wanted_scrub_previews(None)
            .await
            .expect("pictures run beside the job");
        drop(job);
        let mut pass = PreparationPass::default();
        let mut claiming = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
        let asked = async {
            while !manager.wanted_scrub_previews_must_wait() {
                tokio::task::yield_now().await;
            }
        };
        let claimed = tokio::select! {
            biased;
            claimed = &mut claiming => claimed,
            () = asked => {
                drop(pictures);
                (&mut claiming).await
            }
        };
        drop(claiming);
        match claimed {
            Some(PreparationClaim::Copy(_, active, _turn)) if !encoded => active.finish().await,
            Some(PreparationClaim::Encoded(_, active, _turn)) if encoded => active.finish().await,
            _ => panic!(
                "the output takes its turn; left behind: {:?}",
                pass.refusals
            ),
        }
    }
}

/// Later slices of a text translation somebody watches only try the lane, so
/// an output leaves its turn to them, whether they asked before or during the
/// wait. Its row stays queued for the next pass.
#[tokio::test]
async fn an_output_leaves_its_turn_to_a_watched_text_translation() {
    use crate::fragment_admission::SubtitleCapacity;
    for encoded in [false, true] {
        let (store, file, base) = d2_store_with_file().await;
        let manager = node(&store, base.path());
        let row = if encoded {
            d2_queue_encoded_row_sized(&store, &file, NODE, "text", file.size, 64 << 20).await
        } else {
            d2_queue_copy_row(&store, &file, NODE, "text").await
        };
        let running = manager.admit_fragment(1).await.expect("maintenance runs");
        let mut pass = PreparationPass::default();
        let in_lane = Arc::clone(&pass.waiting);
        let mut waiting = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
        wait_in_lane(&mut waiting, &in_lane).await;
        manager.note_viewer_text();
        drop(running);
        assert!(waiting.await.is_none(), "asked for during the wait");
        assert_eq!(pass.refusals, BTreeMap::from([("lane_turn_refused", 1)]));
        let mut pass = PreparationPass::default();
        let next = claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass).await;
        assert!(next.is_none(), "asked for before the wait");
        assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
        assert!(
            manager.admit_speech().await.is_some(),
            "the next slice gets the lane"
        );
    }
}

#[tokio::test]
async fn giving_up_ends_the_wait_and_leaves_no_place_in_the_queue() {
    let (store, file, base) = d2_store_with_file().await;
    let manager = node(&store, base.path());
    let row = d2_queue_copy_row(&store, &file, NODE, "stopped").await;
    let running = manager.admit_fragment(1).await.expect("maintenance runs");
    let mut pass = PreparationPass::default();
    let give_up = pass.give_up.clone();
    let in_lane = Arc::clone(&pass.waiting);
    let mut waiting = Box::pin(claim(&store, &manager, OUTPUTS, i64::MAX, &mut pass));
    wait_in_lane(&mut waiting, &in_lane).await;
    give_up.cancel();
    assert!(waiting.await.is_none());
    assert_eq!(pass.refusals, BTreeMap::from([("lane_wait_ended", 1)]));
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
    drop(running);
    assert!(
        manager.admit_fragment(1).await.is_some(),
        "no reservation is left in the lane"
    );
}

/// Speculative work takes only a free lane. Refused, it used to end the pass
/// before the pass reached a viewer's row ordered behind it.
#[tokio::test]
async fn a_refused_speculative_row_does_not_hide_a_viewers_row() {
    use plurx_core::domain::{NewPretranscodeJob, PretranscodeRequirements};
    let (store, file, base) = d2_store_with_file().await;
    let manager = node(&store, base.path());
    let policy = manager
        .try_pretranscode_policy_snapshot()
        .await
        .expect("policy");
    let now = crate::media_sessions::unix_ms();
    let speculative = uuid::Uuid::new_v4().to_string();
    store
        .enqueue_job(
            plurx_core::store::background_jobs_pretranscode::enqueue_request(&NewPretranscodeJob {
                id: speculative.clone(),
                dedupe_key: "speculative-first".into(),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                target_height: 240,
                policy_generation: policy.generation.clone(),
                requirements_json: serde_json::to_string(&PretranscodeRequirements {
                    version: PretranscodeRequirements::VERSION,
                    decoder: "hevc".into(),
                    acceptable_encoder_families: policy.acceptable_encoder_families(),
                    output_contract: "hls-mpegts-v1".into(),
                    tone_map: false,
                    output_grade: "sdr".into(),
                    scratch_bytes: 1,
                })
                .expect("requirements"),
                // The copy row's priority, and older: listed ahead of it.
                reason: "in_progress".into(),
                priority: 1,
                not_before_ms: now - 60_000,
                created_at_ms: now - 60_000,
            })
            .expect("request"),
        )
        .await
        .expect("enqueue");
    let row = d2_queue_copy_row(&store, &file, NODE, "behind").await;
    let running = manager.admit_fragment(1).await.expect("maintenance runs");
    let mut pass = PreparationPass::default();
    let in_lane = Arc::clone(&pass.waiting);
    let mut waiting = Box::pin(claim(&store, &manager, LANES, i64::MAX, &mut pass));
    wait_in_lane(&mut waiting, &in_lane).await;
    drop(running);
    match waiting.await {
        Some(PreparationClaim::Copy(job, active, _turn)) => {
            assert_eq!(job.id, row);
            active.finish().await;
        }
        _ => panic!("the viewer's row is claimed behind a refused speculative one"),
    }
    assert_eq!(
        pass.refusals,
        BTreeMap::from([("speculative_admission_refused", 1)]),
        "the speculative row was reached first"
    );
    assert_eq!(d2_job_state(&store, &speculative).await, JobState::Queued);
}

#[tokio::test]
async fn an_output_the_registry_has_no_room_for_says_so() {
    let (store, file, base) = d2_store_with_file().await;
    let manager = node(&store, base.path());
    d2_queue_copy_row(&store, &file, NODE, "copy-full").await;
    d2_queue_encoded_row_sized(&store, &file, NODE, "encoded-full", file.size, 64 << 20).await;
    let mut pass = PreparationPass::default();
    assert!(claim(&store, &manager, OUTPUTS, 1, &mut pass)
        .await
        .is_none());
    assert_eq!(pass.refusals, BTreeMap::from([("output_capacity", 2)]));
    assert!(
        !manager.background_worker_in_use(),
        "no turn was taken for it"
    );
}

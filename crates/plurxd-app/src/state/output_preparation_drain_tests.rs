use std::{sync::Arc, time::Duration};

use crate::vodserve::copy_preparation_fixture::{
    d2_job_state, d2_queue_copy_row, d2_queue_copy_row_sized, d2_queue_copy_row_with_id,
    d2_queue_encoded_row_sized, d2_store_with_file, CopyPreparationAuthority,
};
use plurx_core::store::{SqliteStore, Store};

#[tokio::test]
async fn disabled_queued_rows_are_cancelled_without_a_claim() {
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    // Schedule off, no capacity, and a target node that does not exist: a
    // claim could never take this row. The drain still cancels it.
    let id = d2_queue_copy_row(&store, &file, "absent-node", "absent").await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    assert_eq!(
        jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Off)
            .await,
        1
    );
    assert_eq!(d2_job_state(&store, &id).await, JobState::Cancelled);
    // A second node (or tick) finds nothing left.
    assert_eq!(
        jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Off)
            .await,
        0
    );
    // An admitted kind is left alone.
    let kept = d2_queue_copy_row(&store, &file, "absent-node", "kept").await;
    assert_eq!(
        jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Copy)
            .await,
        0
    );
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

/// A4 review: the preparation lane opens on the applied view, but the drain
/// cancels work, so it acts on the Store's switch. A view that still says
/// copy does not save a row the Store's switch has turned off, and a view
/// that has not applied an enable does not cancel a row the Store admits.
#[tokio::test]
async fn the_output_drain_acts_on_the_store_switch_not_the_view() {
    use crate::vodserve::OutputPreparation;
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    let view: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("view store"));
    let jobs = Arc::new(
        crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art"))
            .with_applied_view(plurx_core::store::AppliedView::authority(Arc::clone(&view))),
    );
    let key = plurx_core::store::keys::VOD_OUTPUT_PREPARATION;

    view.put_setting(key, OutputPreparation::COPY)
        .await
        .expect("view on");
    store
        .put_setting(key, OutputPreparation::OFF)
        .await
        .expect("store off");
    let cancelled = d2_queue_copy_row(&store, &file, "absent-node", "store-off").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &cancelled).await, JobState::Cancelled);

    view.put_setting(key, OutputPreparation::OFF)
        .await
        .expect("view off");
    store
        .put_setting(key, OutputPreparation::COPY)
        .await
        .expect("store on");
    let kept = d2_queue_copy_row(&store, &file, "absent-node", "store-on").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

/// Regression: copy rows queued before enqueue refused a source larger than
/// the retained-output budget stayed queued for a week. Each asks for the
/// whole budget, so no claim pass ever admits it, and nothing retired it: a
/// node held 17 such rows (56-74 GiB sources, 50 GiB budget) and completed
/// no copy preparation. The Store-driven drain cancels them and keeps a
/// copy the budget can hold.
#[tokio::test]
async fn the_output_drain_cancels_copies_the_budget_can_never_hold() {
    use crate::vodserve::OutputPreparation;
    use plurx_core::store::background_jobs::{JobKind, JobState};
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    store
        .put_setting(
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            OutputPreparation::COPY,
        )
        .await
        .expect("output preparation on");
    store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "50")
        .await
        .expect("budget");
    let budget: i64 = 50 << 30;
    // As a VOD start queued it: the cap is clamped to the whole budget.
    let oversized =
        d2_queue_copy_row_sized(&store, &file, "test-local", "oversized", 56 << 30, budget).await;

    // Unclaimable: once the retained registry holds anything, the row never fits.
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    )
    .with_cache(
        base.path().join("cache"),
        "oversize-test".into(),
        "test-local".into(),
    );
    let mut capabilities = manager.pretranscode_capabilities();
    capabilities.scratch_bytes = i64::MAX;
    assert!(
        crate::background_jobs::claim_pretranscode(
            Arc::clone(&store),
            Arc::new(CopyPreparationAuthority),
            &manager,
            "test-local",
            &[JobKind::CopyOutputPrepare],
            &capabilities,
            i64::MAX,
            budget - 1,
            &[],
            &mut Default::default(),
        )
        .await
        .expect("claim pass")
        .is_none(),
        "no claim pass admits a copy larger than the budget"
    );

    let fits = d2_queue_copy_row(&store, &file, "test-local", "fits").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Cancelled);
    assert_eq!(
        d2_job_state(&store, &fits).await,
        JobState::Queued,
        "a copy the budget can hold stays queued"
    );
    assert_eq!(
        jobs.drain_output_preparation_from_store().await,
        0,
        "the drain settles once"
    );

    // A budget the copy's footprint fits keeps the row; the enqueue guard's predicate.
    let kept_cap = crate::vodserve::retained::copy_preparation_footprint(49 << 30, 0)
        .expect("footprint") as i64;
    let kept =
        d2_queue_copy_row_sized(&store, &file, "test-local", "kept", 49 << 30, kept_cap).await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);

    // A 30 GiB copy queued under the former cap, min(2 x source, budget),
    // asks for the whole budget: superseded by its footprint, so retired.
    let legacy =
        d2_queue_copy_row_sized(&store, &file, "test-local", "legacy", 30 << 30, budget).await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &legacy).await, JobState::Cancelled);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

#[tokio::test]
async fn the_oversized_copy_drain_waits_while_the_cache_is_off() {
    use crate::vodserve::OutputPreparation;
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    store
        .put_setting(
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            OutputPreparation::COPY,
        )
        .await
        .expect("output preparation on");
    let row = d2_queue_copy_row_sized(&store, &file, "test-local", "small", 1 << 30, 3 << 30).await;
    // Off is no budget, not a zero budget: claims pause and the row waits.
    store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "0")
        .await
        .expect("cache off");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
    store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "not a number")
        .await
        .expect("unusable");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
}

#[tokio::test]
async fn the_oversized_copy_drain_reaches_rows_behind_a_full_tick_of_fitting_ones() {
    use crate::vodserve::OutputPreparation;
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    store
        .put_setting(
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            OutputPreparation::COPY,
        )
        .await
        .expect("output preparation on");
    store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "50")
        .await
        .expect("budget");
    // More fitting rows than one tick examines (8 pages of 32), all ordered
    // ahead of the oversized row.
    let fitting_cap = crate::vodserve::retained::copy_preparation_footprint(1 << 30, 0)
        .expect("footprint") as i64;
    for n in 0..300 {
        d2_queue_copy_row_with_id(
            &store,
            &file,
            "test-local",
            &format!("fits-{n}"),
            1 << 30,
            fitting_cap,
            format!("00000000-0000-4000-8000-{n:012}"),
        )
        .await;
    }
    let oversized = d2_queue_copy_row_with_id(
        &store,
        &file,
        "test-local",
        "oversized",
        56 << 30,
        50 << 30,
        "ffffffff-ffff-4fff-8fff-ffffffffffff".into(),
    )
    .await;
    assert_eq!(
        jobs.drain_output_preparation_from_store().await,
        0,
        "the first tick stops short"
    );
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Queued);
    assert_eq!(
        jobs.drain_output_preparation_from_store().await,
        1,
        "the next tick resumes there"
    );
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Cancelled);
}

#[tokio::test]
async fn a_row_claimed_during_the_drain_settles_and_never_stays_cancelling() {
    use plurx_core::store::background_jobs::*;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    // The drain lists the row as queued; a node claims it in the window
    // between that list and the drain's cancel. The hook is that window.
    let token = Arc::new(std::sync::Mutex::new(None));
    let claim_in_window = |job_id: String| {
        let store = Arc::clone(&store);
        let token = Arc::clone(&token);
        async move {
            let queued = store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("row");
            assert_eq!(
                queued.state,
                JobState::Queued,
                "the drain listed it as queued"
            );
            let now = crate::media_sessions::unix_ms();
            match store
                .claim_job(ClaimJob {
                    job_id,
                    expected_revision: queued.revision,
                    node_id: "test-local".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::CopyOutputPrepare,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("claim")
            {
                ClaimOutcome::Claimed { job } => {
                    // The executor accepts physical custody before the drain
                    // cancels its claim; cancellation cannot create a new owner.
                    let active = crate::background_jobs::ActiveBackgroundJob::start(
                        Arc::clone(&store),
                        Arc::new(CopyPreparationAuthority),
                        job.token.expect("claimed owner"),
                        tokio::time::Instant::now() + Duration::from_secs(30),
                        JobKind::CopyOutputPrepare,
                    )
                    .await
                    .expect("owner accepted before cancellation");
                    *token.lock().expect("owner slot") = Some(active);
                }
                other => panic!("claim {other:?}"),
            }
        }
    };
    // Executor alive: the drain's cancel lands on a running row, which goes
    // to cancelling, and its owner settles the cancel.
    let live = d2_queue_copy_row(&store, &file, "test-local", "live").await;
    assert_eq!(
        jobs.drain_disabled_output_preparation_with(
            crate::vodserve::OutputPreparation::Off,
            &claim_in_window
        )
        .await,
        1,
        "the row claimed between list and cancel is still cancelled"
    );
    assert_eq!(
        d2_job_state(&store, &live).await,
        JobState::Cancelling,
        "a row claimed during the drain goes to cancelling, never back to queued"
    );
    let active = token
        .lock()
        .expect("owner slot")
        .take()
        .expect("accepted before the drain");
    active
        .fence()
        .settle(JobSettlement::Cancel)
        .await
        .expect("owner settles the cancel");
    active.finish().await;
    assert_eq!(d2_job_state(&store, &live).await, JobState::Cancelled);
    // Executor gone: the same race, and store upkeep settles at lease expiry.
    let orphaned = d2_queue_copy_row(&store, &file, "test-local", "orphaned").await;
    let now = crate::media_sessions::unix_ms();
    assert_eq!(
        jobs.drain_disabled_output_preparation_with(
            crate::vodserve::OutputPreparation::Off,
            &claim_in_window
        )
        .await,
        1
    );
    let _ = token
        .lock()
        .expect("token slot")
        .take()
        .expect("claimed in the window");
    assert_eq!(d2_job_state(&store, &orphaned).await, JobState::Cancelling);
    store
        .maintain_jobs(now + 24 * 60 * 60 * 1_000)
        .await
        .expect("upkeep");
    assert_ne!(
        d2_job_state(&store, &orphaned).await,
        JobState::Cancelling,
        "a cancelling row whose executor is gone settles at lease expiry"
    );
}

/// Regression: an encoded preparation asked for twice its source, clamped to
/// the budget, so with `cache.max_gb = 50` every source over 25 GiB asked for
/// all of it and waited for a registry with nothing in it. The drain retires
/// those rows and keeps the ones the budget can hold beside other output.
#[tokio::test]
async fn the_output_drain_cancels_encodes_the_budget_can_never_hold() {
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    for (key, value) in [
        (
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            "copy_and_encoded",
        ),
        (plurx_core::store::keys::CACHE_MAX_GB, "50"),
    ] {
        store.put_setting(key, value).await.expect("setting");
    }
    let budget: i64 = 50 << 30;
    let clamped =
        d2_queue_encoded_row_sized(&store, &file, "test-local", "clamped", 59 << 30, budget).await;
    let fits = d2_queue_encoded_row_sized(
        &store,
        &file,
        "test-local",
        "fits",
        20 << 30,
        (40 << 30) + (64 << 20),
    )
    .await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &clamped).await, JobState::Cancelled);
    assert_eq!(d2_job_state(&store, &fits).await, JobState::Queued);
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    // Lowering the budget makes a queued row unpublishable.
    store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "30")
        .await
        .expect("lower budget");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &fits).await, JobState::Cancelled);
}

/// A node's producer, its store and a queued copy, while maintenance holds
/// the heavy lane.
struct BusyNode {
    store: Arc<dyn Store>,
    jobs: Arc<crate::job_manager::JobManager>,
    transcode: Arc<crate::transcode::TranscodeManager>,
    row: String,
    file: plurx_core::domain::MediaFile,
    _base: tempfile::TempDir,
}

const COPY_LANE: crate::background_jobs::PreparationLanes =
    crate::background_jobs::PreparationLanes {
        speculative: false,
        output: crate::vodserve::OutputPreparation::Copy,
    };

async fn busy_node() -> BusyNode {
    let (store, file, base) = d2_store_with_file().await;
    for (key, value) in [
        (
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            crate::vodserve::OutputPreparation::COPY,
        ),
        (plurx_core::store::keys::CACHE_MAX_GB, "50"),
    ] {
        store.put_setting(key, value).await.expect("setting");
    }
    let row = d2_queue_copy_row(&store, &file, "test-local", "busy").await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(
        Arc::clone(&store),
        base.path().join("art"),
    ));
    let transcode = Arc::new(
        crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            plurx_core::transcode::EncoderCaps::default(),
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_decoders(vec!["hevc".to_owned()])
        .with_cache(
            base.path().join("cache"),
            "busy-test".into(),
            "test-local".into(),
        ),
    );
    // The producer claims nothing before the node's first scratch sample.
    std::fs::create_dir_all(base.path().join("cache")).expect("cache root");
    let sampler = tokio::spawn(Arc::clone(&transcode).scratch_space_loop());
    tokio::time::timeout(Duration::from_secs(30), async {
        while transcode.pretranscode_capabilities().scratch_bytes == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("scratch sample");
    sampler.abort();
    BusyNode {
        store,
        jobs,
        transcode,
        row,
        file,
        _base: base,
    }
}

impl BusyNode {
    fn start_pass(&self) -> tokio::task::JoinHandle<()> {
        let jobs = Arc::clone(&self.jobs);
        tokio::spawn(jobs.work_pretranscode_queue(Arc::clone(&self.transcode), COPY_LANE))
    }

    async fn claims(&self) -> i64 {
        self.store
            .background_job(&self.row)
            .await
            .expect("job")
            .expect("row")
            .fence
    }
}

/// Regression: the producer ended its pass at `foreground_or_offline_busy`
/// before it read its queue whenever any maintenance ran, so on a node with
/// a standing backlog it never claimed a viewer's output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_producer_pass_waits_behind_maintenance_and_then_claims_the_output() {
    let node = busy_node().await;
    let running = node
        .transcode
        .admit_fragment(1)
        .await
        .expect("maintenance runs");
    let pass = node.start_pass();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!pass.is_finished(), "the pass waits for the running job");
    assert_eq!(node.claims().await, 0);
    drop(running);
    tokio::time::timeout(Duration::from_secs(60), async {
        while node.claims().await == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the queued output is claimed once the lane is free");
    node.jobs.stop_producing();
    tokio::time::timeout(Duration::from_secs(60), pass)
        .await
        .expect("the pass ends")
        .expect("pass");
}

/// Stop, and turning the output setting off, both end the wait; the row keeps
/// its place and the next pass can start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_producer_pass_ends_on_stop_or_when_its_setting_changes() {
    for stop in [true, false] {
        let node = busy_node().await;
        let running = node
            .transcode
            .admit_fragment(1)
            .await
            .expect("maintenance runs");
        let pass = node.start_pass();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!pass.is_finished(), "the pass waits for the running job");
        if stop {
            assert!(node.jobs.stop_producing(), "a waiting pass can be stopped");
        } else {
            node.store
                .put_setting(
                    plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
                    crate::vodserve::OutputPreparation::OFF,
                )
                .await
                .expect("output preparation off");
        }
        tokio::time::timeout(Duration::from_secs(30), pass)
            .await
            .expect("the wait ends with the lane still held")
            .expect("pass");
        assert_eq!(node.claims().await, 0);
        assert!(!node.jobs.stop_producing(), "no pass is left running");
        drop(running);
        assert!(node.transcode.admit_fragment(1).await.is_some());
    }
}

/// The pass used to leave its last output's title published. With the next
/// claim waiting for hours, Activity showed a finished title, and its Skip
/// cancelled whichever viewer's row was claimed next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_pass_shows_no_finished_title_and_has_nothing_to_skip() {
    let node = busy_node().await;
    let running = node
        .transcode
        .admit_fragment(1)
        .await
        .expect("maintenance runs");
    node.jobs
        .publish_preparation(&node.file, None, "recent_demand", 0)
        .await;
    let pass = node.start_pass();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!pass.is_finished(), "the pass waits for the running job");
    assert!(node.jobs.producing_now().await.is_none());
    assert!(!node.jobs.skip_producing_title().await);
    node.jobs.stop_producing();
    pass.await.expect("pass");
    drop(running);
}

/// A pass keeps the lanes it opened with. When the output switch was turned
/// off during its previous title, its next claim must not take a disabled row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_does_not_claim_an_output_turned_off_since_it_opened() {
    let node = busy_node().await;
    node.store
        .put_setting(
            plurx_core::store::keys::VOD_OUTPUT_PREPARATION,
            crate::vodserve::OutputPreparation::OFF,
        )
        .await
        .expect("output preparation off");
    tokio::time::timeout(Duration::from_secs(30), node.start_pass())
        .await
        .expect("the pass ends")
        .expect("pass");
    assert_eq!(node.claims().await, 0);
}

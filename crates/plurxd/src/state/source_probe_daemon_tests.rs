use std::{path::Path, sync::Arc};

use plurx_core::store::Store;

fn app(dir: &Path, store: Arc<dyn Store>, node_id: &str) -> crate::state::AppState {
    app_with_caps(dir, store, node_id, Default::default())
}

fn app_with_caps(
    dir: &Path,
    store: Arc<dyn Store>,
    node_id: &str,
    caps: plurx_core::transcode::EncoderCaps,
) -> crate::state::AppState {
    crate::state::AppState::new(
        "test".into(),
        store,
        crate::dirs::Dirs {
            artwork: dir.join("artwork"),
            transcode: dir.join("transcode"),
            cache: dir.join("cache"),
            subs: dir.join("subs"),
            runtime_cache: dir.join("runtime"),
            renditions: dir.join("renditions"),
        },
        node_id.into(),
        caps,
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(16)),
    )
}

fn probe_deps(
    dir: &Path,
    store: Arc<dyn Store>,
    node_id: &str,
) -> (crate::source_probe::ProbeDeps, crate::state::AppState) {
    let app = app(dir, store, node_id);
    (app.probe_deps(), app)
}

#[tokio::test]
async fn probe_capacity_refusal_preserves_a_nonfinal_candidate_cursor() {
    crate::source_probe::daemon_tests::probe_capacity_refusal_preserves_a_nonfinal_candidate_cursor(
        probe_deps,
    )
    .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn the_levels_read_is_admitted_and_releases_its_admission() {
    crate::source_probe::the_levels_read_is_admitted_and_releases_its_admission(
        |dir, store, node_id| {
            let mut app = app(dir, Arc::clone(&store), node_id);
            app.replace_transcode_for_test(Arc::new(crate::transcode::TranscodeManager::new(
                store,
                dir.join("transcode"),
                plurx_core::transcode::EncoderCaps::default(),
                plurx_core::transcode::Pipeline::Cpu,
            )));
            (app.probe_deps(), app)
        },
    )
    .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn malformed_output_fails_terminally_until_retried() {
    crate::source_probe::refit_daemon_tests::malformed_output_fails_terminally_until_retried(
        crate::http::background_jobs::summary,
    )
    .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn demand_runs_only_while_a_platform_switch_is_on() {
    crate::source_probe::refit_daemon_tests::demand_runs_only_while_a_platform_switch_is_on(
        probe_deps,
    )
    .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_preempted_fit_resumes_and_equals_an_uninterrupted_one() {
    crate::source_probe::refit_daemon_tests::a_preempted_fit_resumes_and_equals_an_uninterrupted_one(probe_deps).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_cancelled_fit_publishes_nothing_and_stays_terminal() {
    crate::source_probe::refit_daemon_tests::a_cancelled_fit_publishes_nothing_and_stays_terminal(
        probe_deps,
    )
    .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn disabling_all_platforms_yields_active_catalogue_work_until_reenabled() {
    crate::source_probe::refit_daemon_tests::disabling_all_platforms_yields_active_catalogue_work_until_reenabled(probe_deps).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn title_priority_walk_reaches_runnable_probe_beyond_unreadable_first_page() {
    crate::source_probe::title_daemon_tests::title_priority_walk_reaches_runnable_probe_beyond_unreadable_first_page(
        |dir, store, caps| app_with_caps(dir, store, "title-node", caps).probe_deps(),
    )
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "physical: the deployed processing helper, a radeonsi VA-API device and a P7 FEL title"]
async fn physical_title_job_qualifies_a_p7_fel_title_and_stores_its_verdict() {
    crate::source_probe::title_daemon_tests::physical_title_job_qualifies_a_p7_fel_title_and_stores_its_verdict(
        |dir, store, caps, transcode| {
            let mut state = app_with_caps(dir, store, "title-node", caps);
            state.replace_transcode_for_test(transcode);
            state.probe_deps()
        },
    )
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn admitted_title_phase_keeps_its_stage_while_the_probe_loop_refreshes_it() {
    let (store, job_id, active) = crate::background_jobs::tests::active().await;
    crate::source_probe::title_daemon_tests::admitted_title_phase_keeps_its_stage_while_the_probe_loop_refreshes_it(
        store,
        job_id,
        active,
        |store, dir| {
            let jobs = Arc::new(crate::job_manager::JobManager::new(store, dir.to_path_buf()));
            let probe_jobs: Arc<dyn crate::source_probe::ProbeJobs> = jobs.clone();
            (probe_jobs, move || {
                jobs.analysis_progress_snapshot()
                    .into_iter()
                    .map(|row| (row.stage, row.updated_at_ms, row.elapsed_ms))
                    .collect()
            })
        },
    )
    .await;
}

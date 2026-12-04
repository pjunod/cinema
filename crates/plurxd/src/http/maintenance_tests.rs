//! Last-run records and Run now, through the handlers the page calls.
use super::*;
use axum::response::IntoResponse;
use plurx_core::domain::User;
use plurx_core::store::keys;

async fn fixture() -> (AppState, User) {
    let state = crate::http::tests::test_state_without_router();
    let admin = state
        .store
        .create_user("maintenance-admin", "unused", true)
        .await
        .expect("admin");
    (state, admin)
}

async fn runs(state: &AppState, admin: &User) -> MaintenanceRuns {
    let Json(dto) = status(AdminUser(admin.clone()), State(state.clone()))
        .await
        .expect("maintenance status");
    dto.runs
}

/// Wait for the run a Run now started to be recorded as finished.
async fn finished(
    state: &AppState,
    admin: &User,
    pick: fn(&MaintenanceRuns) -> Option<JobRun>,
) -> JobRun {
    for _ in 0..200 {
        if let Some(run) = pick(&runs(state, admin).await) {
            if run.finished_at.is_some() {
                return run;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the run never finished");
}

async fn refused(state: &AppState, admin: &User, job: &str) -> StatusCode {
    match run_now(
        AdminUser(admin.clone()),
        State(state.clone()),
        Path(job.to_owned()),
    )
    .await
    {
        Ok(_) => panic!("{job} unexpectedly started"),
        Err(error) => error.into_response().status(),
    }
}

#[tokio::test]
async fn run_now_starts_the_job_and_the_status_reports_its_result() {
    let (state, admin) = fixture().await;
    let before = runs(&state, &admin).await;
    assert!(before.probe_retry.is_none() && before.transcode_cleanup.is_none());

    let (code, Json(started)) = run_now(
        AdminUser(admin.clone()),
        State(state.clone()),
        Path("probe_retry".to_owned()),
    )
    .await
    .expect("run now");
    assert_eq!(code, StatusCode::ACCEPTED);
    assert_eq!(started.finished_at, None);
    assert_eq!(started.node_id, state.node_id);

    let run = finished(&state, &admin, |runs| runs.probe_retry.clone()).await;
    assert_eq!(run.started_at, started.started_at);
    assert_eq!(run.error, None, "{run:?}");
    assert!(
        matches!(
            run.result,
            Some(crate::state::RunResult::ProbeRetry { attempted: 0, .. })
        ),
        "{run:?}"
    );
    // Run now is a run: it moves the scheduler's clock like a scheduled one.
    let stamp = state
        .store
        .get_setting(keys::JOB_LAST_PROBE_RETRY)
        .await
        .expect("stamp read");
    assert!(stamp.is_some(), "Run now stamps the schedule");

    let (code, _) = run_now(
        AdminUser(admin.clone()),
        State(state.clone()),
        Path("transcode_cleanup".to_owned()),
    )
    .await
    .expect("run now");
    assert_eq!(code, StatusCode::ACCEPTED);
    let cleanup = finished(&state, &admin, |runs| runs.transcode_cleanup.clone()).await;
    assert!(
        cleanup.result.is_some() || cleanup.error.is_some(),
        "a finished cleanup says what it found or why it could not: {cleanup:?}"
    );
}

#[tokio::test]
async fn run_now_refuses_a_running_job_and_jobs_without_run_now() {
    let (state, admin) = fixture().await;
    let held = state
        .jobs
        .acquire_job("repair:probe".to_owned())
        .await
        .expect("lease read")
        .expect("lease");
    assert_eq!(
        refused(&state, &admin, "probe_retry").await,
        StatusCode::CONFLICT
    );
    let _ = held.release().await;
    for job in ["scan_on_startup", "cache_produce", "vod_index"] {
        assert_eq!(refused(&state, &admin, job).await, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn a_run_left_open_by_a_stopped_process_is_closed_at_startup() {
    let (state, admin) = fixture().await;
    let open = format!(
        r#"{{"started_at":100,"trigger":"scheduled","node_id":"{}"}}"#,
        state.node_id
    );
    let elsewhere = r#"{"started_at":100,"trigger":"scheduled","node_id":"another-node"}"#;
    state
        .store
        .put_setting(keys::JOB_RUN_PROBE_RETRY, &open)
        .await
        .expect("seed");
    state
        .store
        .put_setting(keys::JOB_RUN_ARTWORK_RETRY, elsewhere)
        .await
        .expect("seed");
    state.jobs.close_interrupted_runs().await;
    let after = runs(&state, &admin).await;
    let closed = after.probe_retry.expect("record");
    assert!(closed.finished_at.is_some());
    assert!(closed
        .error
        .as_deref()
        .unwrap_or("")
        .starts_with("Interrupted"));
    assert_eq!(
        after.artwork_retry.expect("record").finished_at,
        None,
        "another node's run is that node's to close"
    );
}

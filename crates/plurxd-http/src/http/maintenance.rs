//! Settings › Maintenance: what each scheduled job last did, and Run now.
//!
//! The settings themselves stay on `/settings`; this is the part of the page
//! that is about runs rather than choices.
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::{AppState, JobRun, MaintenanceJob, MaintenanceRuns, RunNowError};

#[derive(Serialize)]
pub struct MaintenanceDto {
    /// The node these settings and runs are read from. The page names it,
    /// because cleanup and the cache are this node's alone.
    pub node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// `std::env::consts::OS`. The page shows the Windows conversion switch
    /// only where it can apply.
    pub platform: &'static str,
    pub runs: MaintenanceRuns,
}

/// GET /api/v1/maintenance (admin).
pub async fn status(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<MaintenanceDto>, ApiError> {
    Ok(Json(MaintenanceDto {
        node_id: state.node_id.clone(),
        hostname: state.node_hostname.clone(),
        platform: std::env::consts::OS,
        runs: state.jobs.maintenance_runs().await,
    }))
}

/// POST /api/v1/maintenance/jobs/{job}/run (admin) — start one of the three
/// timed jobs now. Answers 202 with the run it started; the page then reads
/// `GET /maintenance` until that run has finished. A job already running, or
/// a cluster-wide job this node may not take, is a 409 that says which.
pub async fn run_now(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(job): Path<String>,
) -> Result<(StatusCode, Json<JobRun>), ApiError> {
    let job = MaintenanceJob::parse(&job)
        .filter(|job| job.runnable())
        .ok_or(ApiError::NotFound("no such maintenance job"))?;
    match state
        .jobs
        .run_maintenance_job_now(job, Arc::clone(&state.transcode))
        .await
    {
        Ok(run) => {
            tracing::info!(
                job = job.name(),
                "maintenance job started by an administrator"
            );
            Ok((StatusCode::ACCEPTED, Json(run)))
        }
        Err(RunNowError::NotRunnable) => Err(ApiError::NotFound("no such maintenance job")),
        Err(RunNowError::Busy { owner_node_id }) => {
            Err(ApiError::Conflict(if owner_node_id == state.node_id {
                "Already running on this node".to_owned()
            } else {
                format!("Already running on {owner_node_id}")
            }))
        }
        Err(RunNowError::NotEligible) => Err(ApiError::Conflict(
            "This node is not a voter, so it cannot run cluster-wide jobs. Run it from a voter."
                .to_owned(),
        )),
        Err(RunNowError::Store(error)) => Err(error.into()),
    }
}

#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;

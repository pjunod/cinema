//! Admin endpoint for on-demand cluster backups.

use std::path::PathBuf;

use axum::{extract::State, Json};
use plurx_core::cluster::migration::ClusterBackupManifest;

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

#[derive(serde::Deserialize)]
pub(super) struct BackupRequest {
    #[serde(default)]
    output: Option<PathBuf>,
}

#[derive(serde::Serialize)]
pub(super) struct BackupResponse {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest: Option<ClusterBackupManifest>,
}

pub(super) async fn create(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(request): Json<BackupRequest>,
) -> Result<Json<BackupResponse>, ApiError> {
    match state.backup.build(request.output.as_deref()).await? {
        Some((path, manifest)) => Ok(Json(BackupResponse {
            status: "ok",
            path: Some(path),
            manifest: Some(manifest),
        })),
        None => Ok(Json(BackupResponse {
            status: "skipped",
            path: None,
            manifest: None,
        })),
    }
}

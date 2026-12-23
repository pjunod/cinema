//! Observations of the production consumers for daemon-owned queue tests.

use std::{fs::File, path::Path};

use plurx_core::domain::MediaFile;

use crate::{
    fragment_index_cluster::SourceFence, process_control::ChildWork, subtitle_source::StoreAccess,
};

pub const MAX_SIDECAR_BYTES: u64 = super::MAX_SIDECAR_BYTES;
pub const SUBTITLE_WARM_UP: ChildWork = super::SUBTITLE_WARM_UP;

pub fn subtitle_clock_ms() -> i64 {
    super::subtitle_clock_ms()
}

pub async fn remembered_failure(cached: &Path) -> Option<String> {
    super::remembered_failure(cached).await
}

pub async fn valid_sidecar(cached: &Path, max_bytes: u64) -> bool {
    super::valid_sidecar(cached, max_bytes).await
}

pub async fn ensure_vtt_file_with_store(
    dir: &Path,
    file: &MediaFile,
    index: i64,
    access: &StoreAccess,
    work: ChildWork,
) -> Result<File, String> {
    super::ensure_vtt_file_with_store(dir, file, index, access, work).await
}

pub async fn cluster_vtt_into(
    tmp: &Path,
    file: &MediaFile,
    index: i64,
    access: &StoreAccess,
) -> Result<bool, String> {
    super::cluster_vtt_into(tmp, file, index, access).await
}

pub async fn cluster_wait_burn(
    access: &StoreAccess,
    file: &MediaFile,
    index: i64,
    source: &SourceFence,
) -> Result<(), String> {
    super::cluster_wait_burn(access, file, index, source)
        .await
        .map(|_| ())
}

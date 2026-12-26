//! Application state and Store-backed services shared by the daemon's entry points.

// The source workers' typed cluster capabilities deepen their Send bounds.
#![recursion_limit = "256"]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod auth_state;
pub mod background_jobs;
pub mod backup;
pub mod binge;
pub mod hls_route_hooks;
pub mod job_manager;
pub mod library_search;
pub mod media;
pub mod plex_account;
pub mod plex_census;
pub mod settings;
pub mod sharing {
    pub mod asset_wire;
    pub mod control_wire;
    pub mod decision_wire;
    pub mod direct_wire;
    pub mod receiver_presentation;
    pub mod start_decode;
}
pub mod sharing_client;
pub mod state;
pub mod watched;

pub(crate) use plurxd_admission::{admission, fragment_admission};
pub(crate) use plurxd_base::{clock, job_lease, mkv_sparse, produce, schedule, store_result};
pub(crate) use plurxd_cluster::cluster;
pub(crate) use plurxd_media_core::{
    analysis_progress, background_work, cachekeep, chapter_markers, copy_analysis, copyseg,
    dv_disk, dv_refit_serving, dv_tools, ffmpeg, fragindex, fragment_index_cluster,
    hdr10plus_copy_serving, hevc_census, media_sessions, peer_attestation, playback_cache,
    process_control, producer_spawn, source_custody, source_input, source_probe,
    subtitle_ride_along, subtitle_source, subtitles, telemetry, transcode, vodserve,
};

#[cfg(test)]
pub(crate) use plurxd_media_core::playback_viewer_demand;
#[cfg(target_os = "linux")]
use plurxd_media_core::vodencode;

#[cfg(test)]
#[path = "../../../tests/support/plurxd_test_tempdir.rs"]
#[allow(dead_code)]
mod s4_test_tempdir;
#[cfg(test)]
pub(crate) use s4_test_tempdir::test_tempdir;
#[cfg(test)]
#[path = "../../plurxd-media-core/src/test_files.rs"]
#[cfg_attr(
    unix,
    expect(
        dead_code,
        reason = "App tests share the path helper but do not create executable fixtures."
    )
)]
mod test_files;
#[cfg(test)]
pub(crate) use test_files::test_temp_path;

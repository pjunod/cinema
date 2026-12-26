#![recursion_limit = "256"]
#![cfg_attr(test, allow(clippy::disallowed_methods))]
#![cfg_attr(plurx_dv_segment_probe, allow(dead_code))]

pub mod ai_subtitles;
pub mod analysis_progress;
pub mod api_error;
pub mod audio_window;
pub mod availability;
pub mod background_jobs;
pub mod background_work;
pub mod cachekeep;
pub mod chapter_markers;
pub mod copy_analysis;
pub mod copy_index_v3;
pub mod copy_normalization;
#[cfg(unix)]
pub mod copy_ride_along;
pub mod copyrange;
pub mod copyseg;
pub mod decode_facts;
pub mod diagnostics;
#[path = "state/dirs.rs"]
pub mod dirs;
pub mod dv_disk;
pub mod dv_refit_serving;
#[cfg(unix)]
pub mod dv_segment;
pub mod dv_tools;
pub mod ffmpeg;
pub mod ffmpeg_support;
pub mod fontenv;
pub mod fragindex;
pub mod fragment_index_cluster;
pub mod fs_space;
pub mod hdr10plus_copy_serving;
pub mod hdr10plus_generation;
pub mod hdr10plus_rolling;
pub mod hevc_census;
#[cfg(unix)]
pub mod hevc_parameter_set_survey;
pub mod live_tv;
pub mod logbuf;
pub mod m7_copy;
pub mod macos_video;
pub mod media_pool;
pub mod media_sessions;
pub mod meter;
pub(crate) mod object_render_stage;
pub mod offline;
pub mod panics;
pub mod peer_attestation;
pub mod pgs_overlay;
pub mod pipeprobe;
pub mod playback_cache;
#[path = "state/playback_viewer_demand.rs"]
pub mod playback_viewer_demand;
pub mod process_control;
pub mod prodrun;
pub mod producer_spawn;
pub mod progressive;
pub mod renditiondir;
pub mod rolling_provenance;
pub mod scratch_put;
pub mod scrub_previews;
pub mod shared_cache;
pub mod sharing_connection_custody;
pub mod source_custody;
pub mod source_fence;
pub mod source_generation;
pub mod source_input;
pub mod source_probe;
pub mod still_picture;
pub mod storeprobe;
pub mod subtitle_models;
pub mod subtitle_ranges;
pub mod subtitle_ride_along;
pub mod subtitle_source;
pub mod subtitle_text_translation;
pub mod subtitle_transcription;
pub mod subtitle_translation;
pub mod subtitles;
#[path = "state/system_info.rs"]
pub mod system_info;
pub mod telemetry;
pub mod transcode;
pub mod transcoder_optimization;
pub mod vodencode;
pub mod vodgen;
pub mod vodserve;

pub(crate) use plurxd_admission::admission;
pub(crate) use plurxd_admission::fragment_admission;
pub(crate) use plurxd_admission::source_budget;
pub(crate) use plurxd_admission::waitpool;
pub(crate) use plurxd_base::clock;
pub(crate) use plurxd_base::delivery;
pub(crate) use plurxd_base::dvpipe;
#[cfg(test)]
pub(crate) use plurxd_base::job_lease;
pub(crate) use plurxd_base::live_tv_delivery;
pub(crate) use plurxd_base::manifest_cache;
pub(crate) use plurxd_base::mkv_sparse;
pub(crate) use plurxd_base::prodexec;
pub(crate) use plurxd_base::prodsched;
pub(crate) use plurxd_base::produce;
pub(crate) use plurxd_base::redact;
pub(crate) use plurxd_base::rolling_output;
pub(crate) use plurxd_base::scratch_ledger;
pub(crate) use plurxd_base::seam_hooks;
pub(crate) use plurxd_base::store_result;
pub(crate) use plurxd_base::titlestore;
pub(crate) use plurxd_cluster::cluster;
pub(crate) use plurxd_cluster::cluster_features;
pub(crate) use plurxd_cluster::serving_fence;
pub(crate) use plurxd_cluster::settings_changes;
pub(crate) use plurxd_media::decoder_health;
pub(crate) use plurxd_media::subtitle_names;
pub(crate) use plurxd_playback::playback_control;
pub(crate) use plurxd_telemetry::media_io;
pub(crate) use plurxd_telemetry::playstart;
pub(crate) use plurxd_telemetry::session_correlation;

#[cfg(test)]
mod test_files;
#[cfg(test)]
pub(crate) use test_files::test_temp_path;
#[cfg(all(test, unix))]
pub(crate) use test_files::write_test_executable;
#[cfg(all(test, unix))]
mod test_isolation;
#[cfg(all(test, unix))]
pub(crate) use test_isolation::without_system_temp;

#[cfg(test)]
#[path = "../../plurx-core/tests/support/queue_jobs_fixture.rs"]
mod queue_fixture;

#[cfg(any(test, feature = "test-support"))]
#[path = "../../../tests/support/plurxd_test_tempdir.rs"]
mod s4_test_tempdir;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use s4_test_tempdir::test_tempdir;
#[cfg(test)]
pub(crate) use s4_test_tempdir::test_tracing_default;

// The replicated startup fixtures exist only in cluster builds.
#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
use plurx_core as observer_core;
#[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
#[allow(dead_code)]
#[path = "../../plurx-core/tests/fixtures/startup_observer.rs"]
mod sharing_fixture_clock;

#[cfg(test)]
#[path = "../../../tests/support/plurxd_owned_loopback.rs"]
mod owned_loopback;
#[cfg(test)]
pub(crate) use owned_loopback::owned_loopback_config;

#[cfg(test)]
#[path = "vod/tests/runtime_startup.rs"]
mod test_runtime_startup;
#[cfg(all(
    test,
    not(all(target_os = "linux", feature = "cluster-integration-tests"))
))]
pub(crate) use test_runtime_startup::canonicalize_storage_roots;
#[cfg(test)]
pub(crate) use test_runtime_startup::resource_runtime;

#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
#[path = "../../plurxd/src/storage_startup.rs"]
mod storage_startup;
#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
use dirs::configured_dirs;
#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
use owned_loopback::owned_cluster_config;
#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
use storage_startup::{
    canonicalize_storage_roots, create_dirs_for_config, create_dirs_for_config_with_runtime,
};

#[cfg(test)]
#[path = "../../plurxd/src/test_runtime.rs"]
mod test_runtime;

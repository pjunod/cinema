//! plurx core: the storage boundary, configuration, and shared domain types.
//!
//! The single most load-bearing decision in this crate is the [`store::Store`]
//! trait: durable application state (users, settings, library metadata and
//! watch state) crosses that interface. Standalone composes native SQLite;
//! explicit clusters compose the Raft backend behind the same contract.
//! Native storage has its own lifecycle and local authority without a
//! replication dependency. See `docs/ARCHITECTURE.md` §2.

// Production children go through `process::spawn_job_owned`; see clippy.toml.
#![cfg_attr(test, allow(clippy::disallowed_methods))]
#[cfg(test)]
extern crate self as plurx_core;
#[cfg(test)]
#[path = "../tests/support/queue_fixture.rs"]
mod queue_fixture;

/// The canonical temporary root for test fixtures. Fixtures that reach the
/// no-follow walk in [`fs_secure`] must start below it: Darwin exposes its
/// per-user temporary directory through `/var`, a system symlink to
/// `/private/var`, which the walker intentionally refuses. Production
/// canonicalises its configured roots once at startup for the same reason.
#[cfg(test)]
pub(crate) fn test_temp_root() -> std::path::PathBuf {
    std::fs::canonicalize(std::env::temp_dir()).expect("canonical temporary root")
}

/// A fresh fixture directory below [`test_temp_root`].
#[cfg(test)]
pub(crate) fn test_tempdir() -> std::io::Result<tempfile::TempDir> {
    tempfile::tempdir_in(test_temp_root())
}

/// Occupy one of the runtime's blocking threads until the guard is dropped.
///
/// This also holds a paused clock. That clock jumps to the next deadline
/// whenever the runtime is idle, which includes waiting for a socket, but not
/// while a blocking task runs. `tokio::time::advance` still moves it.
#[cfg(test)]
#[must_use]
pub(crate) fn occupy_blocking_thread() -> std::sync::mpsc::Sender<()> {
    let (guard, dropped) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || dropped.recv());
    guard
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod pid_namespace_fixture;

pub mod adaptive_resources;
pub mod annotations;
pub mod auth;
pub mod branded_qr;
pub mod cluster;
pub mod config;
pub mod content_analysis;
pub mod copy_segmenter;
pub mod curation;
pub mod diagnostics;
pub mod domain;
pub mod dvr;
pub mod error;
pub mod fmp4;
#[cfg(unix)]
pub mod fs_secure;
#[cfg(windows)]
pub mod fs_secure_windows;
pub mod hdr10plus_gen;
pub mod source_identity;
#[cfg(windows)]
pub use fs_secure_windows as fs_secure;
pub mod channel_subjects;
pub mod hevc_configuration;
pub mod library_channels;
pub mod live_tv_resource;
pub mod media_io;
pub mod mediafacts;
pub mod metadata;
pub mod output_measurement;
pub mod playback;
pub mod playback_principal;
pub mod plex_source;
pub mod process;
pub mod remote_control;
pub mod resource_custody;
pub mod resource_history;
pub mod resource_limits;
pub mod resource_observation;
pub mod resource_policy;
pub mod resource_settings;
pub mod scan;
pub mod secrets;
pub mod segplan;
pub mod sharing;
pub mod sharing_artwork;
pub mod sharing_catalogue;
pub mod sharing_catalogue_details;
mod sharing_dial;
pub mod sharing_dns;
pub mod sharing_file_locators;
pub mod sharing_ingress_custody;
pub mod sharing_invitation_pack;
pub mod sharing_plex_sessions;
pub mod sharing_receiver_delivery;
pub mod sharing_receiver_progress;
pub mod sharing_receiver_retirement;
pub mod sharing_receiver_sessions;
pub mod sharing_resources;
pub mod sharing_source_sessions;
pub mod sharing_tls;
pub mod storage;
pub mod store;
/// Media fixtures for the test suites, shared so `plurx-core` and `plurxd`
/// cannot drift onto different GOP structures and disagree about what the
/// classifier should have said. Not part of the shipped library.
#[cfg(any(test, feature = "fixtures"))]
#[allow(clippy::disallowed_methods)] // fixtures run ffmpeg directly, never in production
pub mod testfixtures;
pub mod tracks;
pub mod trakt;
pub mod transcode;
pub mod vod_generation;

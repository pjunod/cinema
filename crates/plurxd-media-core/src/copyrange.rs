//! One-input observed copy runtime shared by Source playback, Analysis gap
//! fills and local playback, whose range no local session attaches yet. Whole-source attestation and
//! publication remain Analysis work.

/// Where a range child writes its HEVC source tap: descriptor 8, after the
/// canonical (6) and clock (7) outputs. An argv that names it gets the pipe.
pub(crate) const SOURCE_TAP_URL: &str = "pipe:8";
#[cfg(unix)]
mod census;
#[cfg(unix)]
pub(crate) mod truehd;
/// The copy clock's projection, for tests that tie another timeline to it.
#[cfg(all(test, unix))]
pub(crate) use census::project_media_origin_ms;
#[cfg(unix)]
pub(crate) use census::{head_origin, run_source_census, CopyClockCensus};
#[cfg(unix)]
pub(crate) mod pipes;
#[cfg(unix)]
pub(crate) use pipes::{spawn_source_generation, CopyGenerationOwner, RunningCopyGeneration};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use pipes::{CopyPipeEvent, CopyPipeKind};
#[cfg(unix)]
mod observed;
#[cfg(unix)]
pub(crate) use observed::{
    copy_cut_policy, inspect_canonical_row, CopyMuxEvent, ObservedCopyMux, ObservedCopySegment,
    MAX_PACKETS,
};
#[cfg(unix)]
mod census_format;
#[cfg(unix)]
mod split;
#[cfg(unix)]
pub(crate) use split::SplitRangeRequest;
#[cfg(unix)]
mod storage;
#[cfg(all(unix, any(test, feature = "test-support")))]
pub use storage::a_source_owner_through_its_real_binding;
#[cfg(unix)]
pub(crate) use storage::{CopyRangeFiles, CopyRangeOwner, CopyRangePublisher};

#[cfg(unix)]
mod fill;
#[cfg(unix)]
pub(crate) use fill::{fill_copy_gap, CopyGapFill, CopyGapFillError};
#[cfg(unix)]
mod local;
#[cfg(unix)]
pub use local::reap_range_manifests;
#[cfg(unix)]
pub(crate) use local::{LocalCopyRange, LocalCopyRangeStart};
#[cfg(unix)]
mod meter;
#[cfg(unix)]
mod start_window;
#[cfg(unix)]
pub(crate) use start_window::{rehearse_start_window, StartWindow, StartWindowRehearsal};
#[cfg(unix)]
mod production;
#[cfg(unix)]
pub(crate) use observed::admission_charge;
#[cfg(unix)]
pub(crate) use production::{
    CommitWaiter, CopyRangeProduction, DeadlineEnd, ProducedRange, ReadBankRule,
};

/// The source read a sparse-cue title lands within before its landing is
/// verified, unchanged from before copies were charged by what they hold.
#[cfg(unix)]
const SEEK_LANDING_READ_BYTES: u64 = 96 * 1024 * 1024;
/// What a seeked generation may read from its source before its landing is
/// verified: a source-read allowance, not a memory figure. It equals the
/// allowance before copies were charged by what they hold: the landing read,
/// one segment and the census.
#[cfg(unix)]
pub(crate) const SOURCE_SEEK_BOOTSTRAP_BYTES: u64 = SEEK_LANDING_READ_BYTES
    + plurx_core::transcode::COPY_SEGMENT_MAX_BYTES as u64
    + census::MAX_CENSUS_SOURCE_BYTES;

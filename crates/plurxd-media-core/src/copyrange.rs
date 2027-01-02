//! One-input observed copy runtime shared by Source playback, Analysis gap
//! fills and later local playback. Whole-source attestation and publication
//! remain Analysis work.

/// Where a range child writes its HEVC source tap: descriptor 8, after the
/// canonical (6) and clock (7) outputs. An argv that names it gets the pipe.
pub(crate) const SOURCE_TAP_URL: &str = "pipe:8";
/// Where a copy child writes its canonical MP4 and its source packet clock.
/// Like the tap's, these name the Unix descriptor in the recipe; the spawn
/// substitutes the platform's own URL ([`pipes`]).
pub(crate) const CANONICAL_URL: &str = "pipe:6";
pub(crate) const CLOCK_URL: &str = "pipe:7";
mod census;
#[cfg(unix)]
pub(crate) mod truehd;
/// The copy clock's projection, for tests that tie another timeline to it.
#[cfg(test)]
pub(crate) use census::project_media_origin_ms;
pub(crate) use census::{run_source_census, CopyClockCensus};
pub(crate) mod pipes;
pub(crate) use pipes::{spawn_source_generation, CopyGenerationOwner, RunningCopyGeneration};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use pipes::{CopyPipeEvent, CopyPipeKind};
mod observed;
pub(crate) use observed::{CopyMuxEvent, ObservedCopyMux, ObservedCopySegment};
mod census_format;
mod split;
pub(crate) use split::SplitRangeRequest;
mod storage;
pub(crate) use storage::{CopyRangeFiles, CopyRangePublisher};

mod fill;
pub(crate) use fill::{fill_copy_gap, CopyGapFill, CopyGapFillError};
mod meter;
pub(crate) use meter::ProductionMark;
mod start_window;
pub(crate) use start_window::{rehearse_start_window, StartWindow, StartWindowRehearsal};
mod production;
pub(crate) use observed::admission_charge;
pub(crate) use production::{CommitWaiter, CopyRangeProduction, DeadlineEnd, ProducedRange};

/// The source read a sparse-cue title lands within before its landing is
/// verified, unchanged from before copies were charged by what they hold.
const SEEK_LANDING_READ_BYTES: u64 = 96 * 1024 * 1024;
/// What a seeked generation may read from its source before its landing is
/// verified: a source-read allowance, not a memory figure. It equals the
/// allowance before copies were charged by what they hold: the landing read,
/// one segment and the census.
pub(crate) const SOURCE_SEEK_BOOTSTRAP_BYTES: u64 = SEEK_LANDING_READ_BYTES
    + plurx_core::transcode::COPY_SEGMENT_MAX_BYTES as u64
    + census::MAX_CENSUS_SOURCE_BYTES;

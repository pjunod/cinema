//! Playback metrics, media I/O observations and diagnostic snapshots.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

use plurxd_base::clock;

pub mod diagnostics;
pub mod diagnostics_delivery;
pub mod media_io;
pub mod session_correlation;
pub mod telemetry;

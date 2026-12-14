//! plurxd's leaf modules: code that depends on nothing else in the daemon.
//!
//! Split out of plurxd (effort E-C93C62BED1, slice S1b) so this code compiles
//! once, apart from the daemon. plurxd re-exports every module at its old
//! path, so nothing that imports them changed. A module belongs here only if
//! everything it uses, its tests included, is in this crate or outside plurxd.

#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod admitted_work;
pub mod cli_exit;
pub mod clock;
pub mod delivery;
pub mod dvpipe;
pub mod job_lease;
pub mod live_tv_delivery;
pub mod manifest_cache;
pub mod mkv_sparse;
pub mod online_subtitles;
pub mod prodexec;
pub mod prodsched;
pub mod produce;
pub mod progress;
pub mod reader_formats;
pub mod redact;
pub mod rolling_output;
pub mod schedule;
pub mod scratch_ledger;
pub mod seam_hooks;
pub mod source_input;
pub mod store_result;
pub mod titlestore;
pub mod trakt;

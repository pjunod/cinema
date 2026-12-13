//! Worker reservations, playback priority and blocked segment admission.
use plurxd_telemetry::telemetry;

pub mod admission;
pub mod background_jobs;
mod checkpoint_lease;
pub mod fragment_admission;
pub use plurxd_cluster::source_budget;
pub mod waitpool;

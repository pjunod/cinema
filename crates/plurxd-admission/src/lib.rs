//! Worker reservations, playback priority and blocked segment admission.
use plurxd_telemetry::telemetry;

pub mod admission;
pub mod background_jobs;
pub mod fragment_admission;
pub mod source_budget;
pub mod waitpool;

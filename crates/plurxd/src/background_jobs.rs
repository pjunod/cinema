//! Daemon adapters for shared background job admission.
pub(crate) use plurxd_admission::background_jobs::*;

pub(crate) use plurxd_media_core::background_jobs::analysis_reconcile;

#[cfg(test)]
#[path = "../../plurx-core/tests/support/subtitle_jobs.rs"]
pub(crate) mod subtitle_fixture;

#[cfg(test)]
#[path = "../../../tests/support/active_background_job.rs"]
mod test_support;

#[cfg(test)]
#[path = "background_jobs/daemon_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "background_jobs/source_tests.rs"]
mod source;

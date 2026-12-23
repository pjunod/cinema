//! Daemon mount for application background jobs and their integration fixtures.
pub(crate) use plurxd_app::background_jobs::*;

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

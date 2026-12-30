//! Daemon compatibility paths for the application job manager.

pub use plurxd_app::job_manager::*;

#[cfg(test)]
#[path = "state/job_manager_daemon_tests.rs"]
mod tests;

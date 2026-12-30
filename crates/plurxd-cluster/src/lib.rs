//! plurxd's cluster layer: code that serves the cluster and depends on
//! nothing else in the daemon.
//!
//! Split out of plurxd (effort E-C93C62BED1, slice C) so this code and its
//! tests compile once, apart from the daemon. plurxd re-exports every module
//! at its old path, so nothing that imports them changed. A module belongs
//! here only if everything it uses, its tests included, is in this crate or
//! outside plurxd.

#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod cluster;
pub mod cluster_features;
pub mod serving_fence;
pub mod settings_changes;
pub mod source_attestation;
pub mod source_budget;
pub mod wal_cli;

// wal_cli builds the daemon's CLI exit error at `crate::cli_exit`, as it did
// inside plurxd. Only the clustered WAL tool reports one.
#[cfg(feature = "cluster")]
use plurxd_base::cli_exit::cli_exit;

/// A temporary directory under the canonical temporary root, as plurxd's
/// own test helper makes it: Darwin exposes its per-user temporary directory
/// through `/var`, a system symlink to `/private/var`, which the production
/// no-follow walker intentionally refuses.
#[cfg(test)]
fn test_tempdir() -> std::io::Result<tempfile::TempDir> {
    let root = std::fs::canonicalize(std::env::temp_dir())?;
    tempfile::tempdir_in(root)
}

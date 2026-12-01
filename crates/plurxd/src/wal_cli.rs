//! Command-line entry points for offline Raft WAL diagnostics.

use std::path::PathBuf;

use clap::Subcommand;

#[cfg(feature = "cluster")]
#[path = "wal_cluster.rs"]
mod clustered;

#[cfg(feature = "cluster")]
pub(crate) use clustered::run;

#[derive(Subcommand)]
pub(crate) enum WalCommand {
    /// Inspect local lock ownership, metadata, and WAL boundaries without opening a store.
    Status {
        /// Authoritative Plurx data directory; defaults to the loaded config.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Verify stopped-node metadata/header/record CRC and retained-index invariants.
    Verify {
        #[arg(long)]
        data_dir: PathBuf,
        /// Retained for the operator contract; inspection already verifies every bounded record.
        #[arg(long)]
        deep: bool,
    },
    /// Additively copy stopped-node WAL evidence and a checksum manifest.
    Backup {
        #[arg(long)]
        data_dir: PathBuf,
        /// New directory. Existing paths are never overwritten.
        #[arg(long)]
        output: PathBuf,
    },
    /// Produce a machine-readable, fingerprint-bound next-action plan.
    RecoveryPlan {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[cfg(not(feature = "cluster"))]
pub(crate) async fn run(
    _command: WalCommand,
    _config: &plurx_core::config::Config,
) -> anyhow::Result<()> {
    anyhow::bail!("offline Raft WAL diagnostics require a cluster-enabled plurxd build")
}

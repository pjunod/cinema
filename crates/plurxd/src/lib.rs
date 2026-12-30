// Production children go through `process_control::spawn_job_owned`; see
// clippy.toml.
// Typed cluster capabilities deepen the existing source-worker Send proof.
// Keep the proof enforced; allow the compiler to traverse the full type graph.
// The daemon unit harness uses replicated fixtures. Standalone is tested
// through the actual default binary in tests/standalone_startup.rs.
#![cfg(not(all(test, not(feature = "cluster"))))]
#![recursion_limit = "256"]
#![cfg_attr(test, allow(clippy::disallowed_methods))]
#![cfg_attr(plurx_dv_segment_probe, allow(dead_code))]
use plurx_core::process::bounded as bounded_process;

pub(crate) use plurxd_media_core::ai_subtitles;
pub(crate) use plurxd_media_core::dv_disk;
#[cfg(all(unix, plurx_dv_segment_probe))]
pub(crate) use plurxd_media_core::dv_segment;
pub(crate) use plurxd_media_core::dv_tools;
pub(crate) use plurxd_media_core::ffmpeg;
pub(crate) use plurxd_media_core::ffmpeg_support;
mod resource_runtime;
mod shared_start_cli;
mod startup_store;
mod storage_startup;
use storage_startup::{
    canonicalize_configured_dir, canonicalize_storage_roots, create_dirs_for_config_with_runtime,
    existing_shared_cache_roots,
};
#[cfg(test)]
use storage_startup::{
    create_dirs_for_config, create_dirs_for_storage_with_protected_policy, StartupScratchCleanup,
    TRANSCODE_SCRATCH_MARKER,
};
#[cfg(all(test, unix))]
use storage_startup::{ensure_distinct_storage_identities, prepare_storage_dirs};
// The M7 source hash is stamped by build.rs; its unit tests run here.
#[cfg(test)]
#[path = "../build_support/m7_source.rs"]
mod m7_source;
#[cfg(windows)]
mod windows_service;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
#[cfg(any(feature = "cluster", test))]
use plurx_core::cluster::coordination::StoreCoordinator;
#[cfg(feature = "cluster")]
use plurx_core::cluster::migration::connect_activated_store;
use plurx_core::config::Config;
#[cfg(test)]
use plurx_core::config::StorageConfig;
#[cfg(any(feature = "cluster", test))]
use plurx_core::domain::LibraryKind;
#[cfg(any(feature = "cluster", test))]
use plurx_core::metadata::{self, AniListClient, TmdbClient};
use plurx_core::store::keys;
#[cfg(test)]
use plurx_core::store::SqliteStore;
#[cfg(any(feature = "cluster", test))]
use plurx_core::store::Store;
use sha2::{Digest, Sha256};
use std::io::IsTerminal;
use tracing_subscriber::EnvFilter;

#[cfg(any(feature = "cluster", test))]
use crate::job_lease::acquire_cluster_job;
use plurxd_media_core::copyrange;
use plurxd_media_core::system_info::{DecodeProbeBinding, SystemInfo};

#[cfg(test)]
#[path = "../../../tests/support/plurxd_test_tempdir.rs"]
#[allow(
    dead_code,
    reason = "Only the daemon subset of this shared test fixture is used here."
)]
mod s4_test_tempdir;
#[cfg(test)]
pub(crate) use s4_test_tempdir::test_tempdir;

#[cfg(test)]
#[path = "../../../tests/support/plurxd_owned_loopback.rs"]
#[allow(
    dead_code,
    reason = "Only the daemon subset of this shared test fixture is used here."
)]
mod owned_loopback;
#[cfg(test)]
pub(crate) use owned_loopback::{owned_cluster_config, owned_loopback_config};

#[cfg(test)]
#[path = "../../plurxd-media-core/src/test_files.rs"]
#[allow(
    dead_code,
    reason = "Only the daemon subset of this shared test fixture is used here."
)]
mod test_files;
use plurxd_http::{
    advertise_with, boot_observing, drained_a_dead_core, start_mdns_advertiser,
    trigger_shutdown_registration_failpoint, Boot, StartupObservationHttp,
};
#[cfg(all(test, unix))]
pub(crate) use test_files::write_test_executable;

#[cfg(all(test, unix))]
mod test_executable_tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Four real fork/exec attempts accompany each of 300 fixture rounds.
    /// Per-round barriers bound the work to 1200 forker children; a slow
    /// writer cannot turn this race control into an unbounded exec storm.
    #[test]
    fn a_fixture_executes_at_once_while_other_threads_fork() {
        use std::os::unix::process::CommandExt;
        use std::sync::{mpsc, Barrier};

        let root = crate::test_tempdir().expect("root");
        let stop = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(5));
        let done = Arc::new(Barrier::new(5));
        let (results, completed) = mpsc::channel();
        let mut forkers: Vec<std::thread::JoinHandle<()>> = Vec::new();
        let mut armed = Vec::new();
        for _ in 0..4 {
            let (arm, ready) = mpsc::channel::<()>();
            let stop = Arc::clone(&stop);
            let start = Arc::clone(&start);
            let done = Arc::clone(&done);
            let results = results.clone();
            let forker = std::thread::Builder::new().spawn(move || {
                // Partial thread creation must not strand a fixed-size barrier.
                if ready.recv().is_err() {
                    return;
                }
                loop {
                    start.wait();
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let outcome = std::panic::catch_unwind(|| {
                        let mut command = std::process::Command::new("/usr/bin/true");
                        // SAFETY: pre_exec forces fork, so CLOEXEC descriptors
                        // remain inherited until exec. poll with no descriptors
                        // is a bounded, POSIX async-signal-safe 1ms hold. The
                        // callback neither allocates nor takes a Rust lock.
                        unsafe {
                            command.pre_exec(|| {
                                if libc::poll(std::ptr::null_mut(), 0, 1) < 0 {
                                    return Err(std::io::Error::last_os_error());
                                }
                                Ok(())
                            });
                        }
                        let status = command.status().expect("forker child must execute");
                        assert!(status.success(), "forker child failed: {status}");
                    });
                    // The receiver remains alive until every worker is joined.
                    let _ = results.send(outcome);
                    done.wait();
                }
            });
            match forker {
                Ok(forker) => {
                    forkers.push(forker);
                    armed.push(arm);
                }
                Err(error) => {
                    drop(armed);
                    for forker in forkers {
                        let _ = forker.join();
                    }
                    panic!("start all four forkers: {error}");
                }
            }
        }
        for arm in armed {
            arm.send(()).expect("arm an owned forker");
        }
        drop(results);
        let outcome = std::panic::catch_unwind(|| {
            for index in 0..300 {
                start.wait();
                let fixture = std::panic::catch_unwind(|| {
                    let path = root.path().join(format!("fixture-{index}"));
                    crate::write_test_executable(&path, "#!/bin/sh\nexit 7\n", 0o700);
                    let status = std::process::Command::new(&path)
                        .status()
                        .unwrap_or_else(|error| panic!("fixture {index} did not execute: {error}"));
                    assert_eq!(status.code(), Some(7), "fixture {index} ran its own body");
                });
                // Every worker reaches this even when its child failed. Release
                // it and drain all four outcomes before propagating any panic.
                done.wait();
                let mut fork_failure = None;
                for _ in 0..4 {
                    if let Err(panic) = completed.recv().expect("each forker reports its round") {
                        fork_failure.get_or_insert(panic);
                    }
                }
                if let Err(panic) = fixture {
                    std::panic::resume_unwind(panic);
                }
                if let Some(panic) = fork_failure {
                    std::panic::resume_unwind(panic);
                }
            }
        });
        stop.store(true, Ordering::Release);
        start.wait();
        let mut join_failure = None;
        for forker in forkers {
            if let Err(panic) = forker.join() {
                join_failure.get_or_insert(panic);
            }
        }
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
        if let Some(panic) = join_failure {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn a_fixture_gets_exactly_the_mode_asked_for() {
        use std::os::unix::fs::PermissionsExt;

        let root = crate::test_tempdir().expect("root");
        for mode in [0o700, 0o755, 0o500] {
            let path = root.path().join(format!("mode-{mode:o}"));
            crate::write_test_executable(&path, "#!/bin/sh\n", mode);
            let actual = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(actual, mode, "{}", path.display());
            assert_eq!(std::fs::read(&path).expect("contents"), b"#!/bin/sh\n");
        }
    }
}

#[derive(Parser)]
// `--version` carries the build stamp too: "0.1.0 (v0.1.0-14-gc0ffee)". The
// bare number is what a release *is*; the git description is what someone
// filing a bug is actually running.
#[command(
    name = "plurxd",
    version = crate::version::LONG,
    about = "plurx media server daemon"
)]
struct Cli {
    /// Print the full compiled source commit and exit without loading configuration.
    #[cfg(unix)]
    #[arg(long)]
    source_commit: bool,

    /// Path to a TOML config file (default: ./plurx.toml or
    /// /etc/plurx/plurx.toml if present).
    #[arg(long, global = true, env = "PLURX_CONFIG")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (the default when no subcommand is given).
    Run,
    /// Provision the node-local TLS identity used by the private sharing listener.
    Sharing {
        #[command(subcommand)]
        command: SharingCommand,
    },
    /// Install, remove, or enter the native Windows service.
    #[cfg(windows)]
    Service {
        #[command(subcommand)]
        command: WindowsServiceCommand,
    },
    /// Probe a running local server's /readyz and exit 0/1 (container
    /// health checks: no curl needed in the image).
    Healthcheck,
    /// Print the exact fragment-index engine identity used by this binary.
    MediaRuntimeIdentity,
    /// Validate the installed Dolby Vision helper bundle exactly as the worker
    /// does and print its identity; exit 1 when this binary would refuse it or
    /// none is installed. The image build runs this, so an image cannot ship a
    /// bundle its own daemon rejects.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    DvHelperIdentity,
    /// Advertise a bridge-networked server on the host's Bonjour interfaces.
    /// This is intended for the discovery companion container; the HTTP server
    /// remains attached to its normal Docker networks.
    Advertise {
        /// Base URL where the server is published on the Docker host.
        #[arg(
            long,
            env = "PLURX_DISCOVERY_SERVER_URL",
            default_value = "http://127.0.0.1:32400"
        )]
        server: String,
    },
    /// Refuse the legacy direct-store password reset. An authenticated
    /// daemon-owned recovery control path is required before this can safely
    /// mutate credentials beside cache-only cluster recovery reads.
    ResetPassword {
        /// Username whose password to reset.
        username: String,
        /// Retained for CLI compatibility; the disabled command refuses
        /// before reading, validating, or applying this value.
        #[arg(long)]
        password: Option<String>,
    },
    /// Force provider metadata and artwork through the activated store. Useful
    /// after an artwork-quality upgrade; runs beside the server and requires
    /// it running, because it shares that daemon's voter.
    RefreshMetadata {
        /// Refresh one library id instead of every provider-backed library.
        #[arg(long)]
        library: Option<i64>,
    },
    /// Inspect or prepare a running replicated cluster through its admin API.
    Cluster {
        #[command(subcommand)]
        command: ClusterCommand,
    },
    /// Verify or restore a portable backup while the daemon is stopped.
    Restore {
        /// Existing portable backup directory.
        #[arg(long)]
        archive: PathBuf,
        /// Fresh data directory to populate. Not used with --verify.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Verify checksums, integrity, identity, and credential key without writes.
        #[arg(long)]
        verify: bool,
        /// Rewrite an absolute path prefix, in OLD=NEW form. May be repeated.
        #[arg(long)]
        remap: Vec<String>,
        /// Credential key from a separate secret store instead of the archived key.
        #[arg(long)]
        credential_key: Option<PathBuf>,
        /// Host or IP the restored first voter advertises to later joiners.
        #[arg(long)]
        advertise_host: Option<String>,
    },
    /// Inspect or back up a stopped local Raft WAL. No source mutation is implemented.
    Wal {
        #[command(subcommand)]
        command: crate::wal_cli::WalCommand,
    },
    /// Panic on purpose and exit, so a release binary's backtrace can be read.
    ///
    /// Hidden: it exists to prove the release profile's line tables
    /// symbolicate (docs/ci/SERVICE-LIMITS-CHILD-PRIORITIES-AND-BUILD-HYGIENE.md
    /// §3.5 and §5.6, which name it `--diagnostic-panic`; a subcommand is the
    /// shape this CLI gives every other action), and for an operator to check
    /// the same on a deployed image with `RUST_BACKTRACE=1 plurxd
    /// diagnostic-panic`. It touches no storage and no network.
    #[command(hide = true)]
    DiagnosticPanic,
}

#[derive(Subcommand)]
enum SharingCommand {
    /// Create an owner-only node key and certificate; refuse existing identity files.
    InitTls {
        #[arg(long)]
        key_directory: PathBuf,
    },
    /// Dry-run the shared start of a library's titles on a running Source
    /// node; prints one JSON line per title and client.
    QualifyStart {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        /// Owner-only file containing the admin bearer token.
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Qualify every file of this library, narrowed by --scope.
        #[arg(long)]
        library: Option<i64>,
        /// `hdr` keeps only files scanned as HDR or Dolby Vision.
        #[arg(long, default_value = "all", value_parser = ["all", "hdr"])]
        scope: String,
        /// A file to qualify whatever the library and scope say. Repeatable.
        #[arg(long = "file")]
        files: Vec<i64>,
        /// A client to ask as (default: all). Repeatable.
        #[arg(long = "client")]
        clients: Vec<String>,
        /// Skip files with a smaller id: where an unfinished run resumes.
        #[arg(long)]
        from_file: Option<i64>,
        /// Playback position in seconds (default: zero). Repeatable.
        #[arg(long = "position")]
        positions: Vec<f64>,
    },
}

#[cfg(windows)]
#[derive(Subcommand)]
enum WindowsServiceCommand {
    /// Install and start plurx as an automatic LocalSystem service.
    Install,
    /// Stop and remove the installed plurx service.
    Uninstall,
    /// SCM-only entry point installed by `service install`.
    #[command(hide = true)]
    Run,
}

#[derive(Subcommand)]
enum ClusterCommand {
    /// Build one portable, checksummed cluster backup on the running voter.
    Backup {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        /// Owner-only file containing the admin bearer token.
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Existing absolute destination directory; overrides the saved setting.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Print the same versioned aggregate and rollout verdict as the Cluster tab.
    Status {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        /// Owner-only file containing the admin bearer token.
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Emit the versioned JSON response instead of the compact table.
        #[arg(long)]
        json: bool,
    },
    /// Download a bounded, redacted cluster evidence archive.
    SupportBundle {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        /// Owner-only file containing the admin bearer token.
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// New archive path. Existing files are never overwritten.
        #[arg(long)]
        output: PathBuf,
    },
    /// Expireably block new mutable media on one exact safe candidate and wait for drain.
    PrepareRestart {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Must name the backend at --server. Omit to use its local node id.
        #[arg(long)]
        node_id: Option<String>,
    },
    /// Ask the server running on this host whether a deploy may replace it
    /// now, and reserve the restart. Exit 0: go ahead. 1: refused, with the
    /// reasons. 4: no server is there to answer. Needs no token; it must run
    /// as the server's own user (`make docker-up` runs it in the container).
    #[cfg(unix)]
    AdmitReplacement {
        /// Give back a reservation whose deploy changed nothing.
        #[arg(long)]
        release: bool,
    },
    /// Cancel an unexpired process-local restart preparation.
    CancelRestart {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Must name the backend at --server. Omit to use its local node id.
        #[arg(long)]
        node_id: Option<String>,
    },
    /// Clear the web app's public address through any running node, when it
    /// sends browsers somewhere that does not work.
    ClearPublicUrl {
        #[arg(long, default_value = "http://127.0.0.1:32400")]
        server: String,
        /// Owner-only file containing the admin bearer token.
        #[arg(long, env = "PLURX_ADMIN_TOKEN_FILE")]
        token_file: Option<PathBuf>,
        /// Also turn on "Show individual nodes", so page loads stay on each
        /// node even if a public address is saved again.
        #[arg(long)]
        show_nodes: bool,
    },
}

use plurxd_base::cli_exit::{cli_exit, CliExit};

/// The daemon's process entry point; `src/main.rs` only calls this.
#[cfg(not(plurx_dv_segment_probe))]
pub fn main() -> anyhow::Result<()> {
    // First: nothing may be spawned while the launch lock is still inheritable.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    desktop_control::confine_launch_lock()?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if let Some(result) = plurxd_media_core::transcode::planner_worker::dispatch() {
        return result.context("running owned planner worker");
    }
    if let Some(result) = decode_facts::dispatch_probe_bootstrap() {
        result.context("launching namespace-bound probe")?;
        anyhow::bail!("probe exec unexpectedly returned");
    }
    daemon_main()
}

// Source-only validation entry: compile the real production graph without
// unrelated unit bodies. No public command, server listener or qualification.
#[cfg(all(unix, plurx_dv_segment_probe))]
#[tokio::main]
pub async fn main() -> anyhow::Result<()> {
    dv_segment::physical_probe().await;
    Ok(())
}

#[cfg(all(not(unix), plurx_dv_segment_probe))]
compile_error!("DV segment physical probe requires Unix descriptor custody");

/// Set the arena limit before Tokio starts workers. glibc can retain free
/// pages across its default per-CPU arenas while the idle daemon warms.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn configure_daemon_malloc_arenas() {
    let legacy_override = ["MALLOC_ARENA_MAX", "MALLOC_ARENA_TEST"]
        .iter()
        .any(|key| std::env::var_os(key).is_some());
    let tunables = std::env::var_os("GLIBC_TUNABLES");
    if !has_glibc_arena_override(legacy_override, tunables.as_deref()) {
        // SAFETY: M_ARENA_MAX accepts a positive arena count on glibc.
        // mallopt only changes this process's allocator.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 4) };
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn has_glibc_arena_override(legacy_override: bool, tunables: Option<&std::ffi::OsStr>) -> bool {
    legacy_override
        || tunables.is_some_and(|tunables| {
            tunables
                .as_encoded_bytes()
                .split(|&value| value == b':')
                .any(|setting| {
                    setting.starts_with(b"glibc.malloc.arena_max=")
                        || setting.starts_with(b"glibc.malloc.arena_test=")
                })
        })
}

/// How long the runtime's own shutdown may wait for blocking work once the
/// daemon has returned, before the process exits anyway.
const RUNTIME_SHUTDOWN: Duration = Duration::from_secs(10);

/// Every daemon worker's stack, stated rather than inherited. Tokio otherwise
/// takes the default from RUST_MIN_STACK, which CI raises to 8 MiB for debug
/// test futures: a real daemon under test then had four times the stack
/// production has, and futures too large for production passed there.
/// Oversized futures are boxed where they are created, never fixed here.
///
/// A release daemon gets 2 MiB, Tokio's own default and what production has
/// always run. An unoptimized build reserves several times the stack for the
/// same code, so a debug daemon (the real-daemon contracts) gets 8 MiB. That
/// value only fits unoptimized frames and says nothing about production
/// headroom; the release future-size tests guard that.
#[cfg(not(debug_assertions))]
pub const DAEMON_WORKER_STACK_BYTES: usize = 2 * 1024 * 1024;
/// See the release definition: unoptimized frames only, not production headroom.
#[cfg(debug_assertions)]
pub const DAEMON_WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Run the daemon, then drop its runtime (and every task, listener and store
/// handle it still owns) before the process exits: an error's exit status is
/// set only after that, never with `std::process::exit` from inside it.
fn daemon_main() -> anyhow::Result<()> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    configure_daemon_malloc_arenas();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(DAEMON_WORKER_STACK_BYTES)
        .build()
        .context("building the Tokio runtime")?;
    let outcome = runtime.block_on(daemon_run());
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            let code = error
                .downcast_ref::<CliExit>()
                .map_or(1, |error| error.code);
            eprintln!("{error:#}");
            std::process::exit(code);
        }
        // Parsing and configuration errors return from `main` as before.
        Err(error) => Err(error),
    }
}

/// The command line and configuration (whose errors `main` returns), then
/// the command's own outcome.
async fn daemon_run() -> anyhow::Result<anyhow::Result<()>> {
    let cli = Cli::parse();
    #[cfg(unix)]
    if cli.source_commit {
        println!("{}", crate::version::SOURCE_COMMIT);
        return Ok(Ok(()));
    }
    let command = cli.command.unwrap_or(Command::Run);
    let config = Config::load_base(cli.config.as_deref()).context("loading configuration")?;
    match &command {
        Command::Run => {}
        #[cfg(windows)]
        Command::Service {
            command: WindowsServiceCommand::Run,
        } => {}
        _ => config
            .validate_cluster_runtime()
            .context("loading configuration")?,
    }
    Ok(dispatch(command, config, cli.config.as_deref()).await)
}

/// The deliberate panic behind `plurxd diagnostic-panic`. Its own function, and
/// `#[inline(never)]`, so the frame a reader looks for in the backtrace has
/// this name and this file's line number rather than being folded into
/// `dispatch`.
#[inline(never)]
fn diagnostic_panic() -> ! {
    panic!("deliberate panic requested by `plurxd diagnostic-panic`");
}

/// Route a parsed command, separated from `main` so every subcommand but the
/// server itself is reachable without a process launch.
async fn dispatch(
    command: Command,
    mut config: Config,
    config_path: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    #[cfg(not(windows))]
    let _ = config_path;
    match &command {
        Command::Run => {}
        #[cfg(windows)]
        Command::Service { .. } => {}
        Command::ResetPassword { .. } => {
            canonicalize_configured_dir(&mut config.storage.data_dir, "data")?;
        }
        Command::RefreshMetadata { .. } => {}
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::DvHelperIdentity => {}
        Command::Healthcheck
        | Command::MediaRuntimeIdentity
        | Command::Advertise { .. }
        | Command::Cluster { .. }
        | Command::Restore { .. }
        | Command::Wal { .. }
        | Command::Sharing { .. }
        | Command::DiagnosticPanic => {}
    }
    match command {
        Command::Run => run(config).await,
        Command::Sharing {
            command:
                SharingCommand::QualifyStart {
                    server,
                    token_file,
                    library,
                    scope,
                    files,
                    clients,
                    from_file,
                    positions,
                },
        } => {
            shared_start_cli::qualify_start(shared_start_cli::QualifyStart {
                server,
                token_file,
                library,
                scope,
                files,
                clients,
                from_file,
                positions,
            })
            .await
        }
        Command::Sharing {
            command: SharingCommand::InitTls { key_directory },
        } => {
            let now = plurxd_base::clock::clock_ms() / 1000;
            let node = plurx_core::sharing_tls::NodeTls::initialize(&key_directory, now)?;
            println!("SPKI SHA-256: {}", node.spki_sha256);
            println!(
                "Certificate expires at Unix second {}",
                node.expires_at_seconds
            );
            Ok(())
        }
        #[cfg(windows)]
        Command::Service { command } => match command {
            WindowsServiceCommand::Install => {
                windows_service::install(config_path).map_err(Into::into)
            }
            WindowsServiceCommand::Uninstall => windows_service::uninstall().map_err(Into::into),
            WindowsServiceCommand::Run => {
                windows_service::dispatch_service(config).map_err(Into::into)
            }
        },
        Command::DiagnosticPanic => diagnostic_panic(),
        Command::Healthcheck => {
            // One terse line either way — this output lands in `docker inspect`.
            if let Err(error) = healthcheck(&config) {
                eprintln!("unhealthy: {error:#}");
                std::process::exit(1);
            }
            Ok(())
        }
        Command::MediaRuntimeIdentity => {
            println!(
                "{}",
                serde_json::to_string(&media_runtime_identity().await)?
            );
            Ok(())
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::DvHelperIdentity => {
            match crate::dv_tools::installed_helper_identity().await {
                Ok(identity) => println!("{identity}"),
                Err(error) => {
                    eprintln!("DV helper bundle refused: {error}");
                    std::process::exit(1);
                }
            }
            Ok(())
        }
        Command::Advertise { server } => advertise(&server).await,
        Command::ResetPassword { username, password } => {
            reset_password(&config, &username, password).await
        }
        Command::RefreshMetadata { library } => refresh_metadata(&mut config, library).await,
        Command::Cluster { command } => cluster_command(command, &config.storage.data_dir).await,
        Command::Restore {
            archive,
            data_dir,
            verify,
            remap,
            credential_key,
            advertise_host,
        } => {
            use plurx_core::storage::backup::{
                is_native_backup_artifact, restore_native_backup_artifact,
                verify_native_backup_artifact,
            };
            if is_native_backup_artifact(&archive)? {
                anyhow::ensure!(remap.is_empty() && advertise_host.is_none() && credential_key.is_none(),
                    "native restore uses the archived key and does not accept --remap, --advertise-host, or --credential-key");
                if verify {
                    anyhow::ensure!(
                        data_dir.is_none(),
                        "--verify cannot be combined with --data-dir"
                    );
                    let report = verify_native_backup_artifact(&archive)?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    config.storage.data_dir =
                        data_dir.context("--data-dir is required unless --verify is used")?;
                    anyhow::ensure!(
                        !config.cluster.requests_cluster(),
                        "native backup restore requires standalone configuration"
                    );
                    let configured_key = &config.cluster.credential_key_file;
                    let key_target = (!configured_key.as_os_str().is_empty())
                        .then_some(configured_key.as_path());
                    let report = restore_native_backup_artifact(
                        &archive,
                        &config.storage.data_dir,
                        key_target,
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
                return Ok(());
            }
            #[cfg(not(feature = "cluster"))]
            anyhow::bail!(
                "verifying or restoring a cluster backup requires a cluster-enabled plurxd build"
            );

            #[cfg(feature = "cluster")]
            {
                if verify {
                    if data_dir.is_some() || !remap.is_empty() || advertise_host.is_some() {
                        anyhow::bail!(
                            "--verify cannot be combined with --data-dir, --remap, or --advertise-host"
                        );
                    }
                    let report = plurx_core::cluster::migration::verify_cluster_backup_archive(
                        &archive,
                        credential_key.as_deref(),
                    )?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    Ok(())
                } else {
                    let data_dir = data_dir.ok_or_else(|| {
                        anyhow::anyhow!("--data-dir is required unless --verify is used")
                    })?;
                    config.storage.data_dir = data_dir;
                    if let Some(host) = advertise_host {
                        config.cluster.advertise_host = host;
                    }
                    let remaps = parse_restore_remaps(&remap)?;
                    let report = plurx_core::cluster::migration::restore_cluster_backup_archive(
                        &archive,
                        &config,
                        &remaps,
                        credential_key.as_deref(),
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    eprintln!(
                        "restore created a fenced first voter; before directing clients here, \
                         rejoin every surviving old member with a join token issued by this voter: \
                         stop the node, create a new empty data directory owned by the service user, \
                         copy plurx.toml and nothing else into it, move the old directory aside as \
                         a retired copy and put the new one at the configured path, write a fresh \
                         join token where join_token_file points, and start the node"
                    );
                    Ok(())
                }
            }
        }
        Command::Wal { command } => crate::wal_cli::run(command, &config).await,
    }
}

#[derive(Debug, serde::Serialize)]
struct MediaRuntimeIdentity {
    architecture: &'static str,
    application_sha: Option<&'static str>,
    runtime_image_digest: Option<String>,
    package_manifest_sha256: Option<String>,
    engine_digest: String,
    engine_current: bool,
}

/// The index cache key's actual FFmpeg identity, not a lookalike package or
/// version hash. The image build writes the package manifest alongside the
/// shipped tools; a local source build reports that field as unavailable.
async fn media_runtime_identity() -> MediaRuntimeIdentity {
    let manifest = std::fs::read("/usr/share/doc/plurx/media-runtime-packages.txt")
        .ok()
        .map(|bytes| hex::encode(Sha256::digest(bytes)));
    MediaRuntimeIdentity {
        architecture: std::env::consts::ARCH,
        application_sha: option_env!("PLURX_BUILD_SHA").filter(|sha| !sha.is_empty()),
        runtime_image_digest: std::env::var("PLURX_MEDIA_RUNTIME_DIGEST")
            .ok()
            .filter(|digest| !digest.is_empty()),
        package_manifest_sha256: manifest,
        engine_digest: crate::ffmpeg::fragment_index_engine_digest().await,
        engine_current: crate::ffmpeg::fragment_index_engine_is_current().await,
    }
}

#[cfg(feature = "cluster")]
fn parse_restore_remaps(values: &[String]) -> anyhow::Result<Vec<(PathBuf, PathBuf)>> {
    values
        .iter()
        .map(|value| {
            let (from, to) = value
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("restore remap {value:?} must be OLD=NEW"))?;
            if from.is_empty() || to.is_empty() {
                anyhow::bail!("restore remap {value:?} must have non-empty OLD and NEW paths");
            }
            Ok((PathBuf::from(from), PathBuf::from(to)))
        })
        .collect()
}

async fn cluster_command(
    command: ClusterCommand,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    match command {
        ClusterCommand::Backup {
            server,
            token_file,
            output,
        } => cluster_backup_command(&server, token_file.as_deref(), output.as_deref()).await,
        ClusterCommand::Status {
            server,
            token_file,
            json,
        } => cluster_status_command(&server, token_file.as_deref(), json).await,
        ClusterCommand::SupportBundle {
            server,
            token_file,
            output,
        } => cluster_support_bundle_command(&server, token_file.as_deref(), &output).await,
        ClusterCommand::PrepareRestart {
            server,
            token_file,
            node_id,
        } => {
            cluster_prepare_restart_command(&server, token_file.as_deref(), node_id.as_deref())
                .await
        }
        #[cfg(unix)]
        ClusterCommand::AdmitReplacement { release } => {
            admit_replacement_command(data_dir, release).await
        }
        ClusterCommand::CancelRestart {
            server,
            token_file,
            node_id,
        } => {
            cluster_cancel_restart_command(&server, token_file.as_deref(), node_id.as_deref()).await
        }
        ClusterCommand::ClearPublicUrl {
            server,
            token_file,
            show_nodes,
        } => clear_public_url_command(&server, token_file.as_deref(), data_dir, show_nodes).await,
    }
}

async fn cluster_backup_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    output: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let body = serde_json::to_vec(&serde_json::json!({ "output": output }))
        .map_err(|_| cli_exit(2, "cluster backup request could not be encoded"))?;
    let response = cluster_api_request_method(
        server,
        token_file,
        "/api/v1/cluster/backups",
        reqwest::Method::POST,
        Some(body),
    )
    .await?;
    let body = bounded_cli_response(response, 1024 * 1024).await?;
    let response: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| cli_exit(3, "cluster backup returned an invalid response"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&response)
            .map_err(|_| cli_exit(3, "cluster backup response could not be encoded"))?
    );
    Ok(())
}

/// The settings API is never redirected to the public address, so this works
/// on any node whatever that address says.
async fn clear_public_url_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    data_dir: &std::path::Path,
    show_nodes: bool,
) -> anyhow::Result<()> {
    let mut change = serde_json::json!({ "cluster_public_url": "" });
    if show_nodes {
        change["cluster_present_nodes"] = true.into();
    }
    let token = read_owner_only_token(token_file)?;
    let url = cluster_api_url(server, "/api/v1/settings")?;
    let mut response = put_settings(&url, &token, data_dir, &change).await?;
    // A node with built-in HTTPS moves plain HTTP to its own https address.
    if response.status() == reqwest::StatusCode::TEMPORARY_REDIRECT {
        let secure = own_https_url(
            &url,
            response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|location| location.to_str().ok()),
        )
        .ok_or_else(|| {
            cli_exit(
                2,
                format!("{server} redirects this request; pass the https:// address it serves as --server"),
            )
        })?;
        response = put_settings(&secure, &token, data_dir, &change).await?;
    }
    let status = response.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => cli_exit(
                2,
                "the public address was not cleared: the server refused the token; it must belong to a signed-in admin",
            ),
            _ => cli_exit(
                3,
                format!("the public address was not cleared: the server answered HTTP {status}"),
            ),
        });
    }
    println!("public address cleared; every node serves the web app at its own address");
    if show_nodes {
        println!("individual nodes are shown");
    }
    Ok(())
}

/// The https address a node's own redirect names, when following it keeps the
/// request on this machine. Anywhere else the admin token is not sent on.
fn own_https_url(asked: &reqwest::Url, location: Option<&str>) -> Option<reqwest::Url> {
    let next = reqwest::Url::parse(location?).ok()?;
    (is_loopback(asked)
        && asked.scheme() == "http"
        && next.scheme() == "https"
        && next.host_str() == asked.host_str()
        && next.path() == asked.path()
        && next.query().is_none()
        && next.username().is_empty()
        && next.password().is_none())
    .then_some(next)
}

fn is_loopback(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}

/// One settings write. This machine's own https address may answer with the
/// certificate the node generated, so there, and only there, that certificate
/// is trusted besides the usual ones.
async fn put_settings(
    url: &reqwest::Url,
    token: &str,
    data_dir: &std::path::Path,
    change: &serde_json::Value,
) -> anyhow::Result<reqwest::Response> {
    let own_https = url.scheme() == "https" && is_loopback(url);
    let mut client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    let mut untrusted = String::new();
    if own_https {
        match plurxd_http::managed_certificate_pem(data_dir)
            .and_then(|pem| Ok(reqwest::Certificate::from_pem(&pem)?))
        {
            Ok(certificate) => client = client.add_root_certificate(certificate),
            Err(error) => {
                untrusted = format!(
                    "; the node's own certificate could not be read from {}: {error:#}",
                    data_dir.display()
                );
            }
        }
    }
    let client = client
        .build()
        .map_err(|_| cli_exit(2, "could not initialize the HTTP client"))?;
    client
        .put(url.clone())
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(change.to_string())
        .send()
        .await
        .map_err(|_| {
            let origin = url.origin().ascii_serialization();
            cli_exit(
                3,
                if own_https {
                    format!(
                        "the public address was not cleared: {origin} did not answer, or its certificate is not trusted here{untrusted}. Run it as the server's user with the server's --config, or pass --server https://<a name on the certificate you supplied>"
                    )
                } else {
                    format!("the public address was not cleared: {origin} could not be reached")
                },
            )
        })
}

async fn cluster_status_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    json: bool,
) -> anyhow::Result<()> {
    let status = fetch_cluster_aggregate(server, token_file).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&status)
                .map_err(|_| cli_exit(3, "cluster status could not be encoded"))?
        );
    } else {
        print_cluster_status(&status);
    }
    if status.verdict.safe_to_restart_one {
        return Ok(());
    }
    let incomplete = status
        .nodes
        .iter()
        .any(|row| row.observation != crate::http::cluster_operations::ObservationState::Answered);
    Err(cli_exit(
        if incomplete { 3 } else { 1 },
        if incomplete {
            "cluster status is incomplete because one or more required peers were not observed"
        } else {
            "cluster status was collected, but restarting a voter is not safe"
        },
    ))
}

async fn fetch_cluster_aggregate(
    server: &str,
    token_file: Option<&std::path::Path>,
) -> anyhow::Result<crate::http::cluster_operations::ClusterOperationsAggregate> {
    let response = cluster_api_request(server, token_file, "/api/v1/cluster/status").await?;
    let body = bounded_cli_response(response, 1024 * 1024).await?;
    serde_json::from_slice(&body).map_err(|_| {
        cli_exit(
            3,
            "cluster status returned an invalid or incompatible response",
        )
    })
}

fn print_cluster_status(status: &crate::http::cluster_operations::ClusterOperationsAggregate) {
    println!(
        "{:<20} {:<12} {:<18} {:<23} {:<18} MEDIA",
        "NODE", "PROCESS", "SERVING", "RAFT", "WAL"
    );
    for row in &status.nodes {
        let node = row.membership.hostname.as_str();
        if let Some(local) = row.status.as_ref() {
            let serving = if local.serving.ready {
                "ready".to_owned()
            } else {
                format!("fenced:{:?}", local.serving.reason)
            };
            let raft = format!(
                "term {} lag {}",
                local
                    .raft
                    .current_term
                    .map_or_else(|| "?".to_owned(), |value| value.to_string()),
                local
                    .raft
                    .apply_lag_entries
                    .map_or_else(|| "?".to_owned(), |value| value.to_string())
            );
            let wal = local.wal.snapshot.as_ref().map_or_else(
                || "unavailable".to_owned(),
                |wal| format!("{:?} durable {:?}", wal.state, wal.last_durable_index),
            );
            println!(
                "{:<20} {:<12} {:<18} {:<23} {:<18} {} sessions",
                truncate_table(node, 20),
                "live",
                truncate_table(&serving, 18),
                truncate_table(&raft, 23),
                truncate_table(&wal, 18),
                local.media.local_active_sessions,
            );
        } else {
            println!(
                "{:<20} {:<12} {:<18} {:<23} {:<18} unknown",
                truncate_table(node, 20),
                format!("{:?}", row.observation).to_ascii_lowercase(),
                "unknown",
                "unknown",
                "unknown",
            );
        }
    }
    println!();
    println!(
        "safe_to_restart_one: {}",
        status.verdict.safe_to_restart_one
    );
    if let Some(check) = &status.replica_check {
        use plurx_core::cluster::replica_check::ReplicaCheckState;
        let started = i64::try_from(status.observed_at_unix_ms)
            .unwrap_or(i64::MAX)
            .saturating_sub(check.requested_at_ms);
        println!(
            "replica_check: {}, {} nodes compared, {} differ, started {}h ago",
            match check.state {
                ReplicaCheckState::Running => "running",
                ReplicaCheckState::Complete => "complete",
                ReplicaCheckState::Incomplete => "incomplete",
            },
            check.compared_nodes.len(),
            check.mismatches.len(),
            started.max(0) / 3_600_000,
        );
    }
    if let Some(candidate) = status.verdict.candidate_node_id.as_deref() {
        println!("candidate_node_id: {candidate}");
    }
    for blocker in &status.verdict.blockers {
        println!(
            "BLOCKER {}{}: {}",
            blocker.code,
            blocker
                .node_id
                .as_deref()
                .map_or_else(String::new, |node| format!(" [{node}]")),
            blocker.message
        );
    }
    for warning in &status.verdict.warnings {
        println!(
            "WARNING {}{}: {}",
            warning.code,
            warning
                .node_id
                .as_deref()
                .map_or_else(String::new, |node| format!(" [{node}]")),
            warning.message
        );
    }
}

fn truncate_table(value: &str, width: usize) -> String {
    let mut text = value.chars().take(width).collect::<String>();
    if value.chars().count() > width && width > 1 {
        text.pop();
        text.push('…');
    }
    text
}

async fn cluster_support_bundle_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    output: &std::path::Path,
) -> anyhow::Result<()> {
    let response =
        cluster_api_request(server, token_file, "/api/v1/cluster/support-bundle").await?;
    let body = bounded_cli_response(response, 2 * 1024 * 1024).await?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(output).map_err(|error| {
        cli_exit(
            2,
            format!(
                "refusing to overwrite or create support bundle {}: {error}",
                output.display()
            ),
        )
    })?;
    file.write_all(&body)
        .and_then(|()| file.sync_all())
        .map_err(|error| cli_exit(2, format!("writing {}: {error}", output.display())))?;
    println!("wrote redacted support bundle {}", output.display());
    Ok(())
}

async fn cluster_prepare_restart_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    requested_node_id: Option<&str>,
) -> anyhow::Result<()> {
    let preflight = fetch_cluster_aggregate(server, token_file).await?;
    if !preflight.verdict.safe_to_restart_one {
        print_cluster_status(&preflight);
        return Err(cli_exit(
            1,
            "restart preparation refused because the rollout verdict is unsafe",
        ));
    }
    let local_node_id = preflight.membership.local_node_id.as_str();
    let node_id = requested_node_id.unwrap_or(local_node_id);
    if node_id != local_node_id {
        return Err(cli_exit(
            2,
            "--node-id must name the backend at --server; connect directly to the target node",
        ));
    }
    if preflight.verdict.candidate_node_id.as_deref() != Some(node_id) {
        return Err(cli_exit(
            1,
            "this backend is not the current safe restart candidate; connect to the named candidate",
        ));
    }
    let path = format!(
        "/api/v1/cluster/nodes/{}/restart-preparation",
        percent_encode_path_segment(node_id)
    );
    let response = cluster_api_request_method(
        server,
        token_file,
        &path,
        reqwest::Method::POST,
        Some(br#"{"expires_in_seconds":900}"#.to_vec()),
    )
    .await?;
    let body = bounded_cli_response(response, 64 * 1024).await?;
    let mut preparation = serde_json::from_slice::<
        crate::http::cluster_operations::RestartPreparationResponse,
    >(&body)
    .map_err(|_| cli_exit(3, "restart preparation returned an invalid response"))?;
    loop {
        println!(
            "{}: {} owned sessions, {} admissions in flight, drained={}",
            node_id,
            preparation.media.local_active_sessions,
            preparation.media.admissions_in_flight,
            preparation.media.drained
        );
        if !preparation.media.new_admissions_blocked {
            return Err(cli_exit(
                1,
                "restart preparation expired or was canceled before the node drained",
            ));
        }
        if preparation.media.drained {
            println!("Direct-play connections remain a proxy-side check.");
            println!("Run exactly one supervisor command on {node_id}:");
            for command in &preparation.restart_commands {
                println!("  {:<16} {}", command.supervisor, command.command);
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let aggregate = fetch_cluster_aggregate(server, token_file).await?;
        let Some(local) = aggregate
            .nodes
            .iter()
            .find(|row| row.membership.node_id == node_id)
            .and_then(|row| row.status.as_ref())
        else {
            return Err(cli_exit(3, "the prepared node could no longer be observed"));
        };
        preparation.media = local.media.clone();
        preparation.restart_commands = local.media.restart_commands.clone();
    }
}

#[cfg(unix)]
async fn admit_replacement_command(
    data_dir: &std::path::Path,
    release: bool,
) -> anyhow::Result<()> {
    use crate::http::cluster_operations::replacement::socket::{ask, Request};
    let request = if release {
        Request::Release
    } else {
        Request::Admit
    };
    let Some(answer) = ask(data_dir, request)
        .await
        .map_err(|error| cli_exit(1, format!("{error:#}")))?
    else {
        return Err(cli_exit(4, "no server is running here to answer"));
    };
    if !answer.admitted {
        return Err(cli_exit(1, answer.reasons.join("\n")));
    }
    for reason in answer.reasons {
        println!("{reason}");
    }
    Ok(())
}

async fn cluster_cancel_restart_command(
    server: &str,
    token_file: Option<&std::path::Path>,
    requested_node_id: Option<&str>,
) -> anyhow::Result<()> {
    let status = fetch_cluster_aggregate(server, token_file).await?;
    let local_node_id = status.membership.local_node_id.as_str();
    let node_id = requested_node_id.unwrap_or(local_node_id);
    if node_id != local_node_id {
        return Err(cli_exit(
            2,
            "--node-id must name the backend at --server; connect directly to the target node",
        ));
    }
    let path = format!(
        "/api/v1/cluster/nodes/{}/restart-preparation",
        percent_encode_path_segment(node_id)
    );
    let response =
        cluster_api_request_method(server, token_file, &path, reqwest::Method::DELETE, None)
            .await?;
    let body = bounded_cli_response(response, 64 * 1024).await?;
    let canceled = serde_json::from_slice::<
        crate::http::cluster_operations::RestartPreparationResponse,
    >(&body)
    .map_err(|_| cli_exit(3, "restart cancellation returned an invalid response"))?;
    println!(
        "restart preparation canceled on {}; new admissions are enabled",
        canceled.node_id
    );
    Ok(())
}

fn percent_encode_path_segment(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                vec![char::from(byte)]
            }
            _ => format!("%{byte:02X}").chars().collect(),
        })
        .collect()
}

async fn cluster_api_request(
    server: &str,
    token_file: Option<&std::path::Path>,
    path: &str,
) -> anyhow::Result<reqwest::Response> {
    cluster_api_request_method(server, token_file, path, reqwest::Method::GET, None).await
}

async fn cluster_api_request_method(
    server: &str,
    token_file: Option<&std::path::Path>,
    path: &str,
    method: reqwest::Method,
    body: Option<Vec<u8>>,
) -> anyhow::Result<reqwest::Response> {
    let token = read_owner_only_token(token_file)?;
    let url = cluster_api_url(server, path)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| cli_exit(2, "could not initialize the cluster HTTP client"))?;
    let mut request = client.request(method, url).bearer_auth(token);
    if let Some(body) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
    }
    let response = request.send().await.map_err(|_| {
        cli_exit(
            3,
            "cluster status is incomplete because the server is unreachable",
        )
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    Err(cli_exit(
        if matches!(status.as_u16(), 401 | 403 | 404) {
            2
        } else {
            3
        },
        format!("cluster API refused the request with HTTP {status}"),
    ))
}

fn cluster_api_url(server: &str, path: &str) -> anyhow::Result<reqwest::Url> {
    let mut base = reqwest::Url::parse(server)
        .map_err(|_| cli_exit(2, "--server must be an absolute http(s) origin"))?;
    if !matches!(base.scheme(), "http" | "https")
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || !matches!(base.path(), "" | "/")
    {
        return Err(cli_exit(2, "--server must be an absolute http(s) origin"));
    }
    base.set_path(path);
    Ok(base)
}

fn read_owner_only_token(token_file: Option<&std::path::Path>) -> anyhow::Result<String> {
    let path = token_file.ok_or_else(|| {
        cli_exit(
            2,
            "--token-file (or PLURX_ADMIN_TOKEN_FILE) is required; tokens are never accepted on the command line",
        )
    })?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|error| cli_exit(2, format!("reading token file {}: {error}", path.display())))?;
    let metadata = file.metadata().map_err(|error| {
        cli_exit(
            2,
            format!("inspecting token file {}: {error}", path.display()),
        )
    })?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 {
        return Err(cli_exit(
            2,
            "the token file must be a small regular file, not a symlink",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(cli_exit(
                2,
                "the token file must be owned by this user and readable only by its owner (mode 0600)",
            ));
        }
    }
    let mut token = String::new();
    file.take(16 * 1024 + 1)
        .read_to_string(&mut token)
        .map_err(|error| cli_exit(2, format!("reading token file {}: {error}", path.display())))?;
    if token.len() > 16 * 1024 {
        return Err(cli_exit(2, "the token file exceeds the 16 KiB bound"));
    }
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return Err(cli_exit(
            2,
            "the token file does not contain one valid bearer token",
        ));
    }
    Ok(token.to_owned())
}

async fn bounded_cli_response(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| cli_exit(3, "cluster response ended before it was complete"))?
    {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(cli_exit(
                3,
                "cluster response exceeded the bounded size limit",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(not(feature = "cluster"))]
async fn refresh_metadata(_config: &mut Config, _library_id: Option<i64>) -> anyhow::Result<()> {
    anyhow::bail!(
        "refresh-metadata connects to a running replicated store and requires a cluster-enabled plurxd build"
    )
}

/// Re-fetch provider-backed metadata through the activated replicated store.
/// The command refuses a legacy-only data directory because only `run` owns
/// the one-time import and activation sequence.
#[cfg(feature = "cluster")]
async fn refresh_metadata(config: &mut Config, library_id: Option<i64>) -> anyhow::Result<()> {
    // Maintenance must resolve and validate exactly the same storage topology
    // as daemon startup. This remains non-destructive: scratch cleanup is
    // reserved for the lock-owning `run` path.
    let dirs = canonicalize_storage_roots(config)?;
    let store = connect_activated_store(config).await.context(
        "connecting to the activated store: an unmigrated data directory needs \
             `plurxd run` to import it once, and an activated one needs that daemon \
             running because maintenance commands share its voter rather than \
             opening a second store",
    )?;
    let cluster_id = store.instance_id().await?;
    let identity = plurx_core::cluster::initialize_identity(&config.storage.data_dir, &cluster_id)?;
    let artwork_dir = dirs.artwork;
    std::fs::create_dir_all(&artwork_dir)?;
    // A maintenance command runs the same cluster-wide singleton pass a
    // scheduled job would, so it is subject to the same rule. This process has
    // no Raft handle of its own, so the durable admission record in
    // membership.json is what it has; it can only refuse, never grant.
    let authority = crate::job_lease::AdmittedRoleJobAuthority::new(
        plurx_core::cluster::migration::local_cluster_role(&config.storage.data_dir)?,
    );
    refresh_metadata_with_store(
        store,
        &artwork_dir,
        library_id,
        &identity.node_id,
        &authority,
    )
    .await
}

/// What an operator sees when `plurxd refresh-metadata` cannot take the
/// cluster-wide artwork lease.
///
/// A named constant rather than an inline literal because the sentence is the
/// deliverable — it is the only thing the operator gets — and it shipped once
/// with two runs of fourteen spaces in it, from continuation lines that had
/// lost their trailing `\`. Nothing could assert on it while it was inline, so
/// nothing did; [`the_cluster_refusals_read_as_sentences`] asserts on it here.
#[cfg(any(feature = "cluster", test))]
const ARTWORK_PASS_UNAVAILABLE: &str =
    "the artwork provider pass is not available on this node: it is either active on \
     another cluster node, or this node was admitted as a learner and never runs \
     cluster-wide provider work";

#[cfg(any(feature = "cluster", test))]
async fn refresh_metadata_with_store(
    store: Arc<dyn Store>,
    artwork_dir: &std::path::Path,
    library_id: Option<i64>,
    node_id: &str,
    authority: &dyn plurx_core::cluster::coordination::ClusterJobAuthority,
) -> anyhow::Result<()> {
    let libraries = store.list_libraries().await?;

    if let Some(id) = library_id {
        anyhow::ensure!(
            libraries.iter().any(|library| library.id == id),
            "no library with id {id}"
        );
    }

    let tmdb_key = store.get_setting(keys::TMDB_API_KEY).await?;
    let coordinator = StoreCoordinator::new(Arc::clone(&store), node_id.to_owned())?;
    let Some(lease) =
        acquire_cluster_job(&coordinator, authority, "provider:artwork".to_owned()).await?
    else {
        anyhow::bail!(ARTWORK_PASS_UNAVAILABLE);
    };
    let lost = lease.loss_token();
    let publisher = lease.publisher(store.as_ref());
    let result: anyhow::Result<()> = tokio::select! {
        result = async {
            for library in libraries
                .into_iter()
                .filter(|library| library_id.is_none_or(|id| library.id == id))
            {
                match library.kind {
                    LibraryKind::Books | LibraryKind::Home | LibraryKind::Recordings => {
                        println!("{}: skipped provider artwork", library.name);
                    }
                    LibraryKind::Shows if library.anime => {
                        let report = metadata::enrich_anime_library_with_publication(
                            &publisher,
                            &AniListClient::new(),
                            artwork_dir,
                            library.id,
                            true,
                            None,
                            None,
                        )
                        .await;
                        println!("{}: {}", library.name, serde_json::to_string(&report)?);
                    }
                    LibraryKind::Movies | LibraryKind::Shows => {
                        let key = tmdb_key
                            .as_deref()
                            .filter(|key| !key.is_empty())
                            .context("TMDB API key is not configured")?;
                        let report = metadata::enrich_library_with_publication(
                            &publisher,
                            &TmdbClient::new(key),
                            artwork_dir,
                            Some(library.id),
                            true,
                            None,
                        )
                        .await;
                        println!("{}: {}", library.name, serde_json::to_string(&report)?);
                    }
                }
            }
            Ok(())
        } => result,
        () = lost.cancelled() => Err(anyhow::anyhow!(
            "artwork provider pass stopped after losing its cluster lease"
        )),
    };
    drop(publisher);
    let _ = lease.release().await;
    result
}

const RESET_PASSWORD_REQUIRES_DAEMON_CONTROL: &str =
    "password reset is unavailable: a direct replicated Store write cannot invalidate the \
     running daemons' cache-only admin proofs; use an authenticated admin session to reset \
     another user, and do not bypass this refusal with a direct database write";

/// The former console path connected directly to the replicated Store beside
/// the daemon. That write could commit without invalidating any process-local
/// recovery proof, so fail before opening the Store until a daemon-owned,
/// authenticated local control endpoint exists.
async fn reset_password(
    _config: &Config,
    _username: &str,
    _password: Option<String>,
) -> anyhow::Result<()> {
    anyhow::bail!(RESET_PASSWORD_REQUIRES_DAEMON_CONTROL)
}

async fn configure_source_access_roots(
    config: &Config,
    dirs: &crate::dirs::Dirs,
) -> Result<(), String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let validated = match dv_tools::ToolSet::capture().await {
        Ok(Some(tools)) => tools.executable_directories(),
        Ok(None) => Vec::new(),
        Err(error) => {
            tracing::warn!(target: "plurxd::source_custody", %error, "invalid DV helper bundle is excluded from source-access tool roots");
            Vec::new()
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let validated = Vec::new();
    let (owned, tools) = source_custody::daemon_access_root_paths(config, dirs, &validated);
    source_custody::configure_access_roots(&owned, &tools)
}

async fn run(mut config: Config) -> anyhow::Result<()> {
    startup_store::validate_runtime_config(&config)?;
    canonicalize_storage_roots(&mut config)?;
    let logs = init_logging();
    // After the subscriber and before the first task: a panic reported before
    // there is anywhere to report it to reaches only stderr.
    panics::install_panic_hook();
    report_open_file_limit(plurx_core::process::rlimit::raise_open_file_limit());
    // Signal streams must exist before store activation, system probing, or
    // any listener can make this process externally reachable. Installing them
    // is only half of it: nothing polls that future until `serve` first polls
    // its graceful-drain argument, so watching the streams from here is what
    // lets the startup stages below answer a signal instead of finishing every
    // one of them first.
    let shutdown = ShutdownWatch::observing(shutdown_signal());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let desktop = desktop_control::DesktopControl::from_environment()?;

    let observation = Arc::new(StartupObservationHttp::new(config.server.bind));
    let mut selected = match startup_store::StartupStore::open(&config, &observation).await {
        Ok(selected) => selected,
        Err(error) => {
            observation.stop_and_drain().await;
            return Err(error).with_context(|| {
                format!("selecting store in {}", config.storage.data_dir.display())
            });
        }
    };
    if let Err(error) = selected.retain_installation_lock_until_exit() {
        observation.stop_and_drain().await;
        if let Err(close) = selected.shutdown().await {
            tracing::warn!(error = %format!("{close:#}"), "store close failed after the installation lock could not be held");
        }
        return Err(error).context("holding the installation lock until exit");
    }
    selected.log_backend();
    trigger_shutdown_registration_failpoint("after-store-activation");

    let serving = async {
        // `select_daemon_store` renames directories and fsyncs activation
        // markers in a fixed order, so it is the one startup stage that has to
        // finish rather than be cancelled midway. Answer the signal at the
        // boundary just after it instead: no listener exists yet, so stopping
        // here is indistinguishable from never having been asked to start.
        if shutdown.is_signalled() {
            tracing::info!("shutdown signal received during store activation; not serving");
            return Ok(());
        }
        let startup_store::PreparedStore {
            source_layout_ready,
            store,
            cluster_parts,
            catalogue,
            applied,
            identity,
            credential_key,
            backup_source,
        } = Box::pin(selected.prepare())
            .await
            .context("preparing storage for serving")?;
        if !source_layout_ready {
            tracing::info!(target:"plurx::sharing","Source schema readiness pending");
        }
        let resource_runtime =
            resource_runtime::open_before_cleanup(&mut selected, &config).await?;
        let dirs = create_dirs_for_config_with_runtime(&config, resource_runtime.as_deref())?;
        if let Err(error) = configure_source_access_roots(&config, &dirs).await {
            tracing::warn!(%error, "source-access roots unavailable; launches remain unverified");
        }
        // Probing only measures ffmpeg and the host, so cancelling it leaves
        // nothing half-written. Racing it is what keeps `docker stop` during a
        // slow probe from waiting out its grace period while this process
        // finishes measuring hardware it is about to stop using.
        let probed = tokio::select! {
            biased;
            () = shutdown.clone().signalled() => None,
            probed = probe_system(&config, &store, &identity.node_id, &dirs.transcode, &dirs.runtime_cache) => Some(probed?),
        };
        let Some((encoder_caps, system)) = probed else {
            tracing::info!("shutdown signal received during system probing; not serving");
            return Ok(());
        };
        let parts = Boot {
            source_activation_at_boot: Some(source_layout_ready),
            resource_runtime,
            store,
            cluster_parts,
            catalogue,
            applied,
            identity,
            credential_key,
            backup_source,
            dirs,
            encoder_caps,
            system,
            logs,
        };
        boot_observing(
            config,
            parts,
            start_mdns_advertiser,
            shutdown.signalled(),
            Some(Arc::clone(&observation)),
            #[cfg(windows)]
            windows_service::report_listener_ready,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            desktop.clone(),
        )
        .await
    };
    let result = serving.await;
    observation.stop_and_drain().await;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let native_commit = if let Some(desktop) = &desktop {
        desktop.is_committed().await
    } else {
        false
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let native_commit = false;
    // A committed native close, and the close after a dead Raft core, are
    // bounded: neither may hold the process open past 30 s.
    let shutdown = if native_commit || drained_a_dead_core(&result) {
        match tokio::time::timeout(Duration::from_secs(30), selected.shutdown()).await {
            Ok(result) => result.context("closing the selected store"),
            Err(_) => Err(anyhow::anyhow!(
                "store close timed out after 30 s during a bounded shutdown"
            )),
        }
    } else {
        selected
            .shutdown()
            .await
            .context("closing the selected store")
    };
    // Nothing this process started may outlive it, whoever stopped it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let children = desktop_control::end_children().await;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(desktop) = desktop {
        desktop.finish(shutdown.is_ok(), children).await?;
    }
    result.and(shutdown)
}

/// Widen the inherited open-file limit and say what it now is.
///
/// `daemon_main` builds the runtime before any of the daemon's body runs, so
/// there is no "before the runtime starts" to run this in. What matters is
/// that the limit is consulted when a descriptor is opened, and this runs
/// before the store, the system probe and every listener open theirs.
///
/// A limit that cannot be raised is reported and is not fatal: the daemon
/// served on the inherited soft limit before this call existed, and refusing
/// to boot over a resource limit would be a worse failure than the
/// exhaustion it guards against.
fn report_open_file_limit(
    outcome: std::io::Result<Option<plurx_core::process::rlimit::OpenFileLimit>>,
) {
    match outcome {
        Ok(Some(limit)) => tracing::info!(
            "open files: soft {} -> {} (hard {})",
            limit.soft_before,
            limit.soft_after,
            limit.hard
        ),
        // A platform without POSIX resource limits, which is the Windows
        // service. There is no number to report.
        Ok(None) => {}
        Err(error) => tracing::warn!(
            "raising the soft open-file limit failed ({error}); continuing on the inherited limit"
        ),
    }
}

/// Console logging plus separate bounded rings for general and cluster events.
///
/// Cluster INFO/DEBUG detail belongs on Settings → Cluster and is omitted from
/// both the general ring and stdout. WARN/ERROR still reach stdout so a broken
/// voter remains visible to service supervisors before an admin can sign in.
/// The EnvFilter remains global, so `PLURX_LOG` governs every sink.
fn init_logging() -> logbuf::LogBuffers {
    use tracing_subscriber::util::SubscriberInitExt;

    let logs = logbuf::LogBuffers::default();
    logging_subscriber(
        &logs,
        EnvFilter::try_from_env("PLURX_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        LogFormat::from_env(),
        std::io::stdout().is_terminal(),
        std::io::stdout,
    )
    .try_init()
    .ok();
    logs
}

/// How the console sink is formatted.
///
/// `PLURX_LOG_FORMAT=json|text`, default text. An environment variable rather
/// than a replicated setting, beside `PLURX_LOG`, because it describes how
/// *this process's* stdout is consumed: a node whose journald is scraped by a
/// log pipeline needs JSON and its neighbour may not.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LogFormat {
    Text,
    Json,
}

impl LogFormat {
    fn from_env() -> Self {
        Self::parse(std::env::var("PLURX_LOG_FORMAT").ok().as_deref())
    }

    /// Anything that is not `json` is text, including an unset variable and a
    /// misspelling. A log format is not worth refusing a boot over.
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some(value) if value.trim().eq_ignore_ascii_case("json") => Self::Json,
            _ => Self::Text,
        }
    }
}

/// The subscriber `init_logging` installs, built separately so its format and
/// its ANSI decision can be exercised against a captured writer rather than
/// against the process's real stdout.
///
/// The filter is a parameter rather than read from `PLURX_LOG` in here: a test
/// that has to reach into the environment to decide whether its own subscriber
/// will emit anything is a test that fails when a neighbouring test sets the
/// same variable, which is exactly what happened.
///
/// `with_ansi` is set explicitly because `tracing-subscriber` does not check
/// for a terminal: `fmt_layer.rs` turns ANSI on whenever the `ansi` feature is
/// compiled in and `NO_COLOR` is unset, with no TTY detection anywhere, so a
/// systemd unit or a container gets escape bytes in its journal unless the
/// operator knows to set `NO_COLOR`. Under `json` it is forced off regardless,
/// because an escape sequence inside a JSON string field is not a colour, it
/// is a parse hazard.
fn logging_subscriber<W>(
    logs: &logbuf::LogBuffers,
    filter: EnvFilter,
    format: LogFormat,
    ansi: bool,
    writer: W,
) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::Layer;

    // Boxed, and built separately per arm. `fmt::Layer` carries the subscriber
    // type it will be layered onto, so one shared builder reused by both arms
    // would tie the text and JSON layers to the same position in the stack and
    // neither would compile.
    let console: Box<dyn Layer<_> + Send + Sync> = match format {
        LogFormat::Text => Box::new(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(ansi)
                .with_filter(filter_fn(console_target)),
        ),
        LogFormat::Json => Box::new(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .json()
                // Never, whatever the terminal says: an escape sequence inside
                // a JSON string field is not a colour, it is a parse hazard.
                .with_ansi(false)
                .with_filter(filter_fn(console_target)),
        ),
    };

    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(
            logbuf::BufferLayer(Arc::clone(&logs.general)).with_filter(filter_fn(|metadata| {
                !logbuf::is_cluster_target(metadata.target())
            })),
        )
        .with(
            logbuf::BufferLayer(Arc::clone(&logs.cluster)).with_filter(filter_fn(|metadata| {
                logbuf::is_cluster_target(metadata.target())
            })),
        )
        .with(
            logbuf::BufferLayer(Arc::clone(&logs.sharing)).with_filter(filter_fn(|metadata| {
                logbuf::is_sharing_target(metadata.target())
            })),
        )
}

/// Cluster INFO/DEBUG detail belongs on Settings -> Cluster and is kept off
/// stdout; WARN and ERROR still reach it so a broken voter stays visible to a
/// service supervisor before an admin can sign in.
fn console_target(metadata: &tracing::Metadata<'_>) -> bool {
    !logbuf::is_cluster_target(metadata.target()) || *metadata.level() <= tracing::Level::WARN
}

#[cfg(test)]
fn create_dirs_for_storage(storage: &StorageConfig) -> anyhow::Result<crate::dirs::Dirs> {
    create_dirs_for_storage_with_protected(storage, &[], &[])
}

#[cfg(test)]
fn create_dirs_for_storage_with_protected(
    storage: &StorageConfig,
    extra_persistent: &[(&str, &std::path::Path)],
    extra_protected: &[plurx_core::fs_secure::FileIdentity],
) -> anyhow::Result<crate::dirs::Dirs> {
    create_dirs_for_storage_with_protected_policy(
        storage,
        extra_persistent,
        extra_protected,
        StartupScratchCleanup::Clear,
    )
}

#[cfg(test)]
fn create_dirs(data_dir: &std::path::Path) -> anyhow::Result<crate::dirs::Dirs> {
    create_dirs_for_storage(&StorageConfig {
        data_dir: data_dir.to_owned(),
        ..Default::default()
    })
}

async fn start_decode_probe_discovery(
    discovery: impl std::future::Future<
            Output = Result<
                crate::decode_facts::DecodeProbeIdentity,
                crate::decode_facts::DecodeFactError,
            >,
        > + Send
        + 'static,
) -> DecodeProbeBinding {
    let (binding, discoverer) = DecodeProbeBinding::discovering();
    let discover = async move {
        let result = discovery.await.map_err(|error| {
            tracing::warn!(%error, "FFprobe identity is unavailable");
            error.fallback_reason()
        });
        discoverer.complete(result);
    };
    // macOS must compile the packaged parser. Allow the same discovery to
    // finish after startup while the other platforms keep boot-time binding.
    // Playback planning waits for it to settle; startup and health do not.
    if cfg!(target_os = "macos") {
        tokio::spawn(discover);
    } else {
        discover.await;
    }
    binding
}

/// Measure this node's encoders and tone-map graph, and record what was found.
///
/// The subprocess shell of startup: everything here that decides something —
/// which preference the probe runs under, what an env override means — is a
/// tested function it calls.
async fn probe_system(
    config: &Config,
    store: &Arc<dyn plurx_core::store::Store>,
    node_id: &str,
    transcode_dir: &std::path::Path,
    runtime_cache: &std::path::Path,
) -> anyhow::Result<(plurx_core::transcode::EncoderCaps, SystemInfo)> {
    let ffmpeg = crate::ffmpeg::ffmpeg_bin();
    let configured_ffprobe = crate::ffmpeg::ffprobe_bin();
    let configured_bound_ffprobe = crate::ffmpeg::bound_ffprobe_bin();
    let decode_probe_identity = start_decode_probe_discovery(async move {
        crate::decode_facts::DecodeProbeIdentity::discover_at_startup(&configured_bound_ffprobe)
            .await
    })
    .await;
    let ffprobe = configured_ffprobe;
    // Detect available hardware encoders once at startup.
    let encoder_caps = plurx_core::transcode::detect_encoders(&ffmpeg).await;
    let decoders = plurx_core::transcode::detect_video_decoders(&ffmpeg).await;
    // Which decoder this build actually selects for each of those families.
    // Read only by qualified planning, but measured unconditionally: it is a
    // handful of fractional-second probes, and an operator deciding whether to
    // enable qualification needs to see what this node measured before they
    // decide, not after.
    let measured_decoders = plurx_core::transcode::decoder_inventory::measure_selected_decoders(
        &ffmpeg,
        &decoders,
        transcode_dir,
    )
    .await;
    for (codec, backend, decoder) in measured_decoders.measured_paths() {
        tracing::info!(%codec, backend = backend.name(), %decoder, "measured the decoder this ffmpeg selects");
    }
    // The Dolby Vision renderer's CPU debit reads this. Warm it off the boot
    // path: until it is proved, a play is debited the software shape, and a
    // failure is retried on later need (`has_hevc_main10_vaapi_decode`).
    drop(tokio::spawn(async {
        let hevc_main10_vaapi_decode = crate::ffmpeg::has_hevc_main10_vaapi_decode().await;
        tracing::info!(
            hevc_main10_vaapi_decode,
            "measured VA-API HEVC Main10 decode"
        );
    }));

    let hwaccel_pref = resolve_hwaccel_pref(store).await?;
    let hwaccel_override = store
        .get_setting(&plurxd_media_core::system_info::node_hwaccel_key(node_id))
        .await?;
    let hwaccel_pref = hwaccel_override.clone().unwrap_or(hwaccel_pref);
    seed_switch_settings(store).await?;
    seed_always_on_playback_settings(store).await?;
    retire_index_cluster_cache_switch(store).await?;
    // Admission reads only `subtitles.ai.v1`; derive it from the older
    // switches once per cluster before any worker claims.
    crate::ai_subtitles::settings::seed(store.as_ref())
        .await
        .map_err(|error| anyhow::anyhow!("seed AI subtitle settings: {error:?}"))?;
    // Representative comparisons run only on an explicit idle-node request.
    // A saved receipt is reusable only for this executable/fixture/driver set.
    let optimization = match transcoder_optimization::load(store, node_id, &ffmpeg, &encoder_caps)
        .await
    {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(%error, "could not load representative transcode comparison; using validated hardware order");
            None
        }
    };
    let probe_pref = optimization
        .as_ref()
        .filter(|_| hwaccel_pref == "auto" || hwaccel_pref.is_empty())
        .and_then(|report| report.fastest(&encoder_caps))
        .map(|encoder| encoder.family_name().to_owned())
        .unwrap_or_else(|| probe_preference(&hwaccel_pref));
    let encoder_selected = encoder_caps.choose(&probe_pref).label().to_owned();
    // Which tone-map graph this node may use. After encoder detection, because
    // a graph is only worth probing if it can feed the encoder that won. Costs
    // a few seconds on a box with a GPU worth testing and nothing at all on one
    // without.
    let tone_map = pipeprobe::probe(
        transcode_dir,
        runtime_cache,
        encoder_caps.choose(&probe_pref),
    )
    .await;
    // Measure this node's own FFmpeg once, and decide from it whether any
    // retained contract covers the binary that is about to run. A node with no
    // covering contract still reads every child's stderr; it simply reads it
    // without a grammar, which is the honest state for a build nobody has
    // qualified — and it is the state the deployed fleet is in today, because
    // FFmpeg 5.1.9 reports decode failures without naming a stream.
    install_decoder_diagnostic_policy(&ffmpeg).await;
    let measured = Measured {
        ffmpeg_version: ffmpeg_version(&ffmpeg).await,
        decode_probe_identity,
        pacing: crate::ffmpeg::pacing_caps().await,
        dovi_rpu: crate::ffmpeg::has_dovi_rpu().await,
        dovi_reshape: crate::ffmpeg::has_dovi_reshape().await,
        dovi_reshape_hardware: crate::ffmpeg::measure_dovi_reshape_hardware(&encoder_caps).await,
        dovi_passthrough: crate::ffmpeg::has_dovi_passthrough().await,
        hdr10_passthrough: crate::ffmpeg::has_hdr10_passthrough().await,
        hdr10_passthrough_qsv: if encoder_caps.qsv {
            crate::ffmpeg::has_hdr10_passthrough_qsv().await
        } else {
            false
        },
        hdr10_passthrough_vaapi: if encoder_caps.vaapi {
            crate::ffmpeg::has_hdr10_passthrough_vaapi(encoder_caps.vaapi_hdr_policy).await
        } else {
            false
        },
        dovi_passthrough_qsv: if encoder_caps.qsv {
            crate::ffmpeg::has_dovi_passthrough_with(plurx_core::transcode::Encoder::Qsv).await
        } else {
            false
        },
        encoder_selected,
        decoders,
        measured_decoders,
        tone_map,
        dv_disk: crate::dv_disk::probe_capabilities().await,
    };
    let mut system = system_info(
        config,
        ffmpeg,
        ffprobe,
        hwaccel_pref,
        encoder_caps.clone(),
        measured,
    );
    system.hwaccel_override = hwaccel_override;
    system.transcoder_optimization = optimization;
    let support = crate::ffmpeg_support::report(&system).await;
    if !support.package_problems.is_empty()
        || support.rows.iter().any(|row| row.required && !row.included)
    {
        tracing::error!(
            executable = %support.executable,
            package_problems = ?support.package_problems,
            missing = ?support.rows.iter().filter(|row| row.required && !row.included).map(|row| (&row.label, &row.missing)).collect::<Vec<_>>(),
            "FFmpeg does not satisfy this node's media support contract; see Settings > System"
        );
    }
    Ok((encoder_caps, system))
}

/// What the boot probes learned about this machine's ffmpeg.
struct Measured {
    ffmpeg_version: Option<String>,
    decode_probe_identity: DecodeProbeBinding,
    pacing: crate::ffmpeg::PacingCaps,
    dovi_rpu: bool,
    dovi_reshape: bool,
    dovi_reshape_hardware: Vec<plurx_core::transcode::Encoder>,
    dovi_passthrough: bool,
    dovi_passthrough_qsv: bool,
    hdr10_passthrough: bool,
    hdr10_passthrough_qsv: bool,
    hdr10_passthrough_vaapi: bool,
    encoder_selected: String,
    decoders: Vec<String>,
    measured_decoders: plurx_core::transcode::decoder_inventory::MeasuredDecoders,
    tone_map: pipeprobe::PipelineReport,
    dv_disk: crate::dv_disk::DvDiskCapabilities,
}

/// Assemble what the settings page and every session read.
///
/// Separated from the probing so the record itself is checkable: the tone-map
/// report and the encoder here are what a session consults, and a `SystemInfo`
/// whose `encoder_selected` disagreed with its `encoders` would be a settings
/// page describing a node nobody is running.
fn system_info(
    config: &Config,
    ffmpeg: String,
    ffprobe: String,
    hwaccel_pref: String,
    encoders: plurx_core::transcode::EncoderCaps,
    measured: Measured,
) -> SystemInfo {
    SystemInfo {
        data_dir: config.storage.data_dir.display().to_string(),
        ffmpeg_version: measured.ffmpeg_version,
        decode_probe_identity: measured.decode_probe_identity,
        ffmpeg,
        ffprobe,
        hwaccel_pref,
        hwaccel_override: None,
        transcoder_optimization: None,
        encoders,
        decoders: measured.decoders,
        measured_decoders: measured.measured_decoders,
        encoder_selected: measured.encoder_selected,
        tone_map: measured.tone_map,
        pacing: measured.pacing,
        dovi_rpu: measured.dovi_rpu,
        dovi_reshape: measured.dovi_reshape,
        dovi_reshape_hardware: measured.dovi_reshape_hardware,
        dovi_passthrough: measured.dovi_passthrough,
        dovi_passthrough_qsv: measured.dovi_passthrough_qsv,
        hdr10_passthrough: measured.hdr10_passthrough,
        hdr10_passthrough_qsv: measured.hdr10_passthrough_qsv,
        hdr10_passthrough_vaapi: measured.hdr10_passthrough_vaapi,
        dv_disk: measured.dv_disk,
        // Not measured: the conversion is plurx's own code, so the only
        // question is whether an operator has turned it off. The default is
        // on — a Profile 7 title that reaches a Dolby Vision client as HDR10
        // is the thing this exists to stop, so it should not need enabling.
        //
        // The boot record only. What the daemon actually converts is the
        // replicated `playback.dolby_vision_convert` setting, read per
        // request; this variable seeds it once on a node that has never been
        // told either way, and `stored_switch` case-folds both the same way.
        dolby_vision_convert: dv_convert_enabled(std::env::var("PLURX_DV_CONVERT").ok().as_deref()),
    }
}

/// Whether the Profile 7 → 8.1 conversion runs, from the raw environment
/// value.
///
/// Separated from `system_info` so it is testable without setting a process
/// environment variable — which the test harness runs threads in, so a test
/// that set one would decide the answer for whatever else was running.
fn dv_convert_enabled(value: Option<&str>) -> bool {
    !value.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

/// Carry a deployment's `PLURX_PGS_OVERLAY` and `PLURX_DV_CONVERT` across to
/// the settings that replaced them, once.
///
/// Two properties, and both matter.
///
/// **Seed-when-absent, not env-wins.** `resolve_hwaccel_pref` below lets the
/// variable win on every boot, because that one is a hint about this machine's
/// hardware. These two are switches the product now owns: if a stale compose
/// file re-asserted itself at every restart, turning one off in Settings would
/// appear to work and then quietly undo itself on the next deploy, which is
/// worse than the boot-time gate it replaces.
///
/// **First writer wins, and on a cluster that is one node deciding for the
/// fleet.** These settings are replicated; the variables were per-node. So a
/// three-node cluster where one node still carries `PLURX_DV_CONVERT=0` will
/// take that node's answer for every node, if it is the first to upgrade —
/// which is why the write is `get_or_init_setting` rather than a read
/// followed by a put. The atomic form is what makes "first" mean the first
/// durable commit rather than the first node to *look*: an operator changing
/// the switch on node B while node A restarts would otherwise have their
/// change silently reverted by A's compose file. It does not make one node
/// deciding for the fleet correct — it makes it bounded, visible in Settings
/// immediately after, and impossible to repeat on the next restart.
async fn seed_switch_settings(store: &Arc<dyn plurx_core::store::Store>) -> anyhow::Result<()> {
    if let Ok(value) = std::env::var("PLURX_PGS_OVERLAY") {
        let on = plurx_core::store::stored_switch(Some(value.as_str()), false);
        store
            .get_or_init_setting(keys::PGS_OVERLAY, if on { "1" } else { "0" })
            .await?;
    }
    // Only an explicit off is worth recording. This switch defaults on, so a
    // node whose variable was unset or said on already answers the way the
    // absent setting answers, and writing that down would make a stored value
    // where the operator never expressed one — and, on a cluster, would let a
    // node that was never configured claim the key first.
    if let Ok(value) = std::env::var("PLURX_DV_CONVERT") {
        if !plurx_core::store::stored_switch(Some(value.as_str()), true) {
            store.get_or_init_setting(keys::DV_CONVERT, "0").await?;
        }
    }
    Ok(())
}

/// The switches this build always treats as on, and nothing in it reads.
/// Binaries from before 2026-11-18 still read them (and refuse display-aware
/// control while `playback.display_aware_auto` is absent or `0`), so during a
/// rolling deploy the stored value has to say on for both builds to agree.
const ALWAYS_ON_PLAYBACK_SETTINGS: [&str; 5] = [
    "playback.display_aware_auto",
    "playback.auto_abr",
    "playback.network_priors",
    "transcode.content_aware_encoding",
    keys::VOD_ROLLING_RETENTION,
];

/// Marks that [`seed_always_on_playback_settings`] has committed. Written in
/// the same batch as the switches, so a node that dies between the two
/// leaves nothing half-done.
const ALWAYS_ON_PLAYBACK_SETTINGS_SEEDED: &str = "migrations.always_on_playback_2026_11_18";

/// Write `1` to every [`ALWAYS_ON_PLAYBACK_SETTINGS`] key once per cluster,
/// overwriting an operator's old `0`: the switch it named no longer exists.
/// Idempotent: the marker commits with the values in one batch, and every
/// later boot (any node) sees it and writes nothing. Two nodes booting at
/// once both write the same values, which is harmless, so this needs no
/// leader.
async fn seed_always_on_playback_settings(
    store: &Arc<dyn plurx_core::store::Store>,
) -> anyhow::Result<()> {
    if store
        .get_setting(ALWAYS_ON_PLAYBACK_SETTINGS_SEEDED)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let mut values = ALWAYS_ON_PLAYBACK_SETTINGS
        .iter()
        .map(|key| (*key, "1"))
        .collect::<Vec<_>>();
    values.push((ALWAYS_ON_PLAYBACK_SETTINGS_SEEDED, "1"));
    store.put_settings(&values).await?;
    Ok(())
}

/// The retired `playback.vod_index_cluster_cache` switch. This build always
/// uses the shared index cache and never reads the key; it is written `1`
/// once so a binary from before 2026-12-06 behaves like this one during a
/// rolling deploy.
const RETIRED_INDEX_CLUSTER_CACHE: &str = "playback.vod_index_cluster_cache";

/// Marks that [`retire_index_cluster_cache_switch`] has committed. A
/// separate key rather than the switch's own `1`, because an older node's
/// Settings page can still write the switch during a rolling deploy.
const INDEX_CLUSTER_CACHE_RETIRED: &str = "migrations.index_cluster_cache_always_on_2026_12_06";

/// Carry an install that kept analysis off into Activity's analysis pause,
/// once per cluster (owner decision, 2026-12-06).
///
/// Analysis used to have two more stops besides Activity's group pause: the
/// shared index cache switch (absent meant off) and a discovery cadence of
/// `0`. Both are gone; a cadence under the 15 minute floor is raised to it. An install that had either off gets the nearest
/// behaviour the one remaining control offers: `jobs.paused.analysis`, under
/// which nothing is claimed in the background and a viewer waiting on a
/// title is still served. An absent switch counts as off only on an install
/// that already has a library; a new install starts with analysis running.
///
/// `put_setting_if_absent` keeps an operator's own Run or Pause (Activity
/// stores `false` or `true`) over this inference. The marker commits last,
/// with the switch's compatibility value and a valid cadence, so a node that
/// dies part way repeats only idempotent writes on its next boot, and two
/// nodes booting at once write the same values.
async fn retire_index_cluster_cache_switch(
    store: &Arc<dyn plurx_core::store::Store>,
) -> anyhow::Result<()> {
    if store
        .get_setting(INDEX_CLUSTER_CACHE_RETIRED)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let stored = store
        .get_settings(&[RETIRED_INDEX_CLUSTER_CACHE, keys::VOD_INDEX_MINS])
        .await?;
    let switch_off = match stored.get(RETIRED_INDEX_CLUSTER_CACHE) {
        Some(value) => !plurx_core::store::stored_switch(Some(value.as_str()), false),
        None => !store.list_libraries().await?.is_empty(),
    };
    // `0` (or less) was the stop. A cadence of 1 to 14 meant "look more
    // often", never "stop", so it becomes the floor without a pause.
    let cadence = stored
        .get(keys::VOD_INDEX_MINS)
        .and_then(|value| value.trim().parse::<i64>().ok());
    let cadence_off = cadence.is_some_and(|mins| mins <= 0);
    if switch_off || cadence_off {
        let pause = plurx_core::store::background_jobs::job_pause_key(Some("analysis"));
        store.put_setting_if_absent(&pause, "true").await?;
    }
    let mut values = vec![(RETIRED_INDEX_CLUSTER_CACHE, "1")];
    if cadence.is_some_and(|mins| mins < 15) {
        values.push((keys::VOD_INDEX_MINS, "15"));
    }
    values.push((INDEX_CLUSTER_CACHE_RETIRED, "1"));
    store.put_settings(&values).await?;
    Ok(())
}

/// The encoder preference this boot runs under.
///
/// `PLURX_HWACCEL` (documented since Phase 2, previously read by nothing) seeds
/// the stored setting at boot: env wins over the setting, and then the setting
/// is the single source both this probe and the admin UI read, so the two can
/// never disagree about what the node was told to use.
async fn resolve_hwaccel_pref(store: &Arc<dyn plurx_core::store::Store>) -> anyhow::Result<String> {
    if let Some(pref) = hwaccel_override(std::env::var("PLURX_HWACCEL").ok()) {
        store.put_setting(keys::HWACCEL, &pref).await?;
    }
    Ok(store
        .get_setting(keys::HWACCEL)
        .await?
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "auto".to_owned()))
}

/// What an `PLURX_HWACCEL` value seeds the stored setting with, if anything.
///
/// An empty value is what Compose produces for an unset variable, and storing
/// it would overwrite an operator's chosen encoder with "no preference" on
/// every restart.
fn hwaccel_override(raw: Option<String>) -> Option<String> {
    raw.filter(|v| !v.is_empty())
        .map(|v| v.to_lowercase().trim().to_owned())
}

/// The string the encoder chooser is asked with. "auto" is the absence of a
/// preference, not a preference named "auto" — passed through literally it
/// would match no encoder and silently select the software fallback.
fn probe_preference(hwaccel_pref: &str) -> String {
    if hwaccel_pref == "auto" {
        String::new()
    } else {
        hwaccel_pref.to_owned()
    }
}

/// Fetch identity from the running server, then publish that identity through
/// the host's mDNS interfaces. Keeping this process separate is what allows
/// the main container to stay on an external Compose network such as `media`.
async fn advertise(server: &str) -> anyhow::Result<()> {
    init_companion_logging();
    advertise_with(
        server,
        start_mdns_advertiser,
        Duration::from_secs(2),
        shutdown_signal(),
    )
    .await
}

/// Console logging for the discovery companion. It has no admin UI behind it,
/// so there is no in-memory ring to feed — only the container's stdout.
fn init_companion_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("PLURX_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init()
        .ok();
}

/// Resolve and install this process's diagnostic policy.
///
/// Every failure is silence rather than a refusal to start: a node that cannot
/// hash its own FFmpeg loses automatic decoder actions and loses nothing else,
/// and turning a diagnostic capability into an availability requirement would
/// trade a cache problem for an outage.
async fn install_decoder_diagnostic_policy(ffmpeg: &str) {
    let contracts = match crate::decoder_health::DiagnosticContract::load(
        crate::decoder_health::RETAINED_DIAGNOSTIC_CONTRACTS,
    ) {
        Ok(contracts) => contracts,
        Err(error) => {
            tracing::warn!("retained diagnostic contracts are unreadable: {error}");
            Vec::new()
        }
    };
    let build = crate::decoder_health::MeasuredBuild::measure(ffmpeg).await;
    if build.is_none() {
        tracing::info!(
            "ffmpeg build identity could not be measured; diagnostics are observation only"
        );
    }
    let policy = crate::decoder_health::DiagnosticPolicy::new(build, contracts);
    let qualified = policy.measured_build().is_some();
    if !crate::decoder_health::install_diagnostic_policy(policy) {
        tracing::warn!("a decoder diagnostic policy was already installed for this process");
        return;
    }
    tracing::info!(
        measured_build = qualified,
        "decoder diagnostic policy installed"
    );
}

/// First line of `ffmpeg -version` (e.g. "ffmpeg version 6.1.1 …"), if the
/// binary runs at all. Purely informational, for the settings page.
async fn ffmpeg_version(bin: &str) -> Option<String> {
    let out = crate::bounded_process::output(
        bin,
        &["-version"],
        Duration::from_secs(5),
        64 * 1024,
        crate::process_control::ChildWork::background("ffmpeg version probe"),
    )
    .await
    .ok()?;
    if !out.status.success() {
        return None;
    }
    first_version_line(&out.stdout)
}

/// The banner's first line, or nothing.
///
/// `None` rather than an empty string when the binary printed nothing: the
/// settings page renders this verbatim, and a blank version reads as "ffmpeg
/// reported no version" when what happened is that nothing reported at all.
fn first_version_line(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .next()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
}

/// Records a terminate or interrupt signal from the moment startup begins,
/// rather than from the moment something first polls the drain.
///
/// [`shutdown_signal`] installs the OS handlers before this process can become
/// reachable, but installing is not observing. Nothing polls the returned
/// future until `serve` first polls its graceful-shutdown argument, so a signal
/// arriving during store activation or hardware probing stayed buffered in the
/// stream while every remaining startup stage ran to completion. An operator
/// stopping a container midway through activation got no drain and no early
/// exit — just a daemon that kept starting until the grace period ran out and
/// the runtime killed it. Driving the streams from a task started here means
/// the signal is recorded when it arrives, and startup can stop at its next
/// cancel-safe boundary.
///
/// This does not weaken the registration invariant: the handlers are still
/// installed by [`shutdown_signal`] before the future is handed over, so the
/// window between reachability and registration stays closed.
#[derive(Clone)]
struct ShutdownWatch(tokio::sync::watch::Receiver<bool>);

impl ShutdownWatch {
    /// Takes an already-installed signal future and starts polling it now.
    fn observing(signal: impl std::future::Future<Output = ()> + Send + 'static) -> Self {
        let (sender, receiver) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            signal.await;
            // Every receiver being gone means the process is already past the
            // point where a recorded signal could change anything.
            let _ = sender.send(true);
        });
        Self(receiver)
    }

    /// Whether a signal has already been observed. For the startup boundaries
    /// that must not be cancelled mid-stage.
    fn is_signalled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once a signal has been observed, including one that arrived
    /// before this future was first polled.
    async fn signalled(mut self) {
        while !*self.0.borrow_and_update() {
            if self.0.changed().await.is_err() {
                // The driver only ends after sending, so a closed channel with
                // nothing recorded means no signal is ever coming. Never
                // resolving matches what an unsignalled process should do.
                std::future::pending::<()>().await;
            }
        }
    }
}

fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    // Install both Unix streams before returning the future. The caller binds
    // the listener before `serve` first polls its graceful-shutdown future, so
    // creating either stream inside that future leaves a small interval where
    // the process is externally reachable but the signal still has its default
    // terminating action.
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("installing SIGTERM handler");
    #[cfg(unix)]
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .expect("installing SIGINT handler");

    async move {
        #[cfg(unix)]
        let ctrl_c = async move {
            interrupt.recv().await;
        };
        #[cfg(not(unix))]
        let ctrl_c = async {
            tokio::signal::ctrl_c()
                .await
                .expect("installing Ctrl-C handler");
        };
        #[cfg(unix)]
        let terminate = async move {
            terminate.recv().await;
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();
        #[cfg(windows)]
        let service_stop = async {
            if let Some(token) = crate::windows_service::stop_token() {
                token.cancelled().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        #[cfg(not(windows))]
        let service_stop = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
            _ = service_stop => {},
        }
        tracing::info!("shutdown signal received, draining");
    }
}

/// Minimal HTTP/1.0 probe over std TcpStream — deliberately dependency-free.
fn healthcheck(config: &Config) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};

    let addr = SocketAddr::from(([127, 0, 0, 1], config.server.bind.port()));
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .with_context(|| format!("connecting to {addr}"))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(b"GET /readyz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")?;

    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let status_line = response.lines().next().unwrap_or_default();
    if status_line.starts_with("HTTP/1.0 200") || status_line.starts_with("HTTP/1.1 200") {
        println!("healthy");
        Ok(())
    } else {
        anyhow::bail!("unhealthy: {status_line:?}");
    }
}

#[cfg(test)]
mod media_io_guard_tests;
#[cfg(test)]
mod startup_tests;

#[cfg(any(feature = "cluster", test))]
pub(crate) use plurxd_base::job_lease;
pub(crate) use plurxd_cluster::cluster;
pub(crate) use plurxd_cluster::wal_cli;
pub(crate) use plurxd_media::decoder_health;
pub(crate) use plurxd_media_core::decode_facts;
pub(crate) use plurxd_media_core::dirs;
pub(crate) use plurxd_media_core::logbuf;
pub(crate) use plurxd_media_core::panics;
pub(crate) use plurxd_media_core::pipeprobe;
pub(crate) use plurxd_media_core::process_control;
pub(crate) use plurxd_media_core::source_custody;
pub(crate) use plurxd_media_core::transcoder_optimization;
pub(crate) use plurxd_media_core::vodserve;
pub(crate) use plurxd_version::version;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use plurxd_http::desktop_control;
use plurxd_http::http;

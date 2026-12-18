//! Startup custody composition precedes generic cleanup and ordinary serving.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::config::Config;
use plurx_core::error::StoreError;
#[cfg(target_os = "linux")]
use plurx_core::process::containment::NativeDomainLimits;
use plurx_core::resource_custody::{InstallationContext, OpenOptions};

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn parse_native_leaf_limits(value: &str) -> anyhow::Result<NativeDomainLimits> {
    let (memory, tasks) = value
        .split_once(',')
        .context("native leaf limits must be a byte count and task count separated by a comma")?;
    let memory = memory
        .parse()
        .context("invalid native leaf memory byte count")?;
    let tasks = tasks.parse().context("invalid native leaf task count")?;
    Ok(NativeDomainLimits::new(memory, tasks)?)
}

/// Inspect the namespace without following a symlink. Once any custody namespace
/// exists, a missing/malformed witness or database can NEVER become a new install.
#[doc(hidden)]
pub fn installation_context(data_dir: &Path) -> anyhow::Result<InstallationContext> {
    match std::fs::symlink_metadata(data_dir.join("resource-custody")) {
        Ok(_) => Ok(InstallationContext::Existing),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // No physical backend has a separate persisted namespace in v1.
            // Future backends must add their namespace check here before launch.
            Ok(InstallationContext::FirstInstallation)
        }
        Err(_) => anyhow::bail!("resource custody namespace inspection unavailable"),
    }
}

/// Open resource custody before cleanup. The selected store, whichever
/// backend startup chose, supplies the lock-retaining custody options.
pub async fn open_before_cleanup(
    config: &Config,
    shared_roots: impl FnOnce() -> Vec<PathBuf>,
    options_for: impl FnOnce(
        PathBuf,
        Vec<PathBuf>,
        InstallationContext,
    ) -> Result<OpenOptions, StoreError>,
) -> anyhow::Result<Option<Arc<NodeResourceRuntime>>> {
    let installation = installation_context(&config.storage.data_dir)?;
    // Secure durable installation is not implemented on Windows. A genuinely
    // fresh unsupported platform keeps ordinary legacy behavior, NOT an empty
    // physical ledger. Any pre-existing authority must refuse, not be bypassed.
    if !cfg!(unix) {
        anyhow::ensure!(
            installation == InstallationContext::FirstInstallation,
            "existing resource custody cannot be bypassed on an unsupported platform"
        );
        return Ok(None);
    }
    let dirs = crate::dirs::configured_dirs(&config.storage);
    let rendition_root = dirs.renditions.clone();
    let mut excluded = vec![
        dirs.transcode,
        dirs.artwork,
        dirs.cache,
        dirs.subs,
        dirs.runtime_cache,
        dirs.renditions,
    ];
    excluded.extend(shared_roots());
    let options = options_for(config.storage.data_dir.clone(), excluded, installation)
        .context("retaining actual daemon lock for resource custody")?;
    // Enqueued blocking startup is not raced against a cancellation timeout.
    // Its real owner drains and retains the lock even if its async waiter goes.
    let mut runtime = tokio::task::spawn_blocking(move || {
        NodeResourceRuntime::open_for_daemon_startup(options, rendition_root)
            .context("opening authoritative resource custody before cleanup")
    })
    .await
    .context("resource custody startup owner failed")??;
    runtime
        .reconcile_daemon_startup()
        .await
        .context("reconciling exact recovered resource custody")?;
    if requires_startup_job_quarantine(Some(&runtime)) {
        tracing::warn!(
            target: "plurxd::resource_runtime",
            "physical resource custody is unresolved; starting with media work and scratch cleanup quarantined"
        );
        return Ok(Some(Arc::new(runtime)));
    }
    if runtime.has_unreconciled_custody() {
        tracing::warn!(
            target: "plurxd::resource_runtime",
            "serving with protected scratch custody from an exited rolling-copy job"
        );
    }
    #[cfg(target_os = "linux")]
    let runtime = tokio::task::spawn_blocking(move || configure_runtime_for_media(runtime))
        .await
        .context("resource custody native configuration owner failed")??;
    Ok(Some(Arc::new(runtime)))
}

/// An open, validated journal can retain unresolved effects. Keep job
/// admission and generic cleanup closed while the control plane serves it.
pub fn requires_startup_job_quarantine(runtime: Option<&NodeResourceRuntime>) -> bool {
    runtime.is_some_and(NodeResourceRuntime::requires_startup_job_quarantine)
}

#[cfg(target_os = "linux")]
fn configure_runtime_for_media(
    mut runtime: NodeResourceRuntime,
) -> anyhow::Result<NodeResourceRuntime> {
    let native_root = std::env::var_os("PLURX_NATIVE_CGROUP_ROOT").map(PathBuf::from);
    let native_leaf_limits = std::env::var_os("PLURX_NATIVE_CGROUP_LEAF_LIMITS")
        .map(|value| {
            parse_native_leaf_limits(value.to_str().context("native leaf limits must be UTF-8")?)
        })
        .transpose()
        .context("reading PLURX_NATIVE_CGROUP_LEAF_LIMITS")?;
    runtime
        .configure_finite_native_root(native_root, native_leaf_limits)
        .context("validating PLURX_NATIVE_CGROUP_LEAF_LIMITS against its delegated parent")?;
    if let Err(error) =
        runtime.configure_fixed_planning_engine_package(&crate::ffmpeg::ffmpeg_bin())
    {
        tracing::debug!(target: "plurxd::resource_runtime", %error, "installed FFmpeg planning package authority unavailable");
    }
    Ok(runtime)
}

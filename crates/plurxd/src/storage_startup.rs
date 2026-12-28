//! Managed storage preflight and post-lock scratch cleanup. Linux finite VOD
//! qualification uses this same implementation against its selected Store.

use std::path::PathBuf;

use anyhow::Context;
use plurx_core::config::{Config, StorageConfig};

/// Resolve a configured relocation symlink once, before any store or cache
/// path is derived. Capability-style I/O deliberately rejects symlink
/// components; anchoring every daemon path to this canonical trusted root
/// preserves the common "data directory on another disk" deployment without
/// reopening per-request path traversal races.
pub(super) fn canonicalize_configured_dir(path: &mut PathBuf, label: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(&*path)
        .with_context(|| format!("creating configured {label} directory {}", path.display()))?;
    *path = std::fs::canonicalize(&*path).with_context(|| {
        format!(
            "canonicalizing configured {label} directory {}",
            path.display()
        )
    })?;
    Ok(())
}

/// Resolve the optional shared-cache mount only when it is presently
/// available. A missing or failed shared mount must retain #538's node-local
/// fallback instead of preventing the daemon from serving.
fn canonicalize_available_shared_cache(config: &mut Config) {
    let path = &config.cluster.shared_cache_dir;
    if path.as_os_str().is_empty() {
        return;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return;
    };
    if std::fs::metadata(&canonical).is_ok_and(|metadata| metadata.is_dir()) {
        config.cluster.shared_cache_dir = canonical;
    }
}

pub(super) fn existing_shared_cache_roots(
    config: &Config,
) -> Vec<(&'static str, &std::path::Path)> {
    let path = config.cluster.shared_cache_dir.as_path();
    if !path.as_os_str().is_empty()
        && std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
    {
        vec![("verified shared cache root", path)]
    } else {
        Vec::new()
    }
}

pub(super) const TRANSCODE_SCRATCH_MARKER: &str = ".plurx-transcode-scratch";
const TRANSCODE_SCRATCH_MARKER_VERSION: &str = "plurx-transcode-scratch-v1";

pub(super) fn canonicalize_storage_roots(config: &mut Config) -> anyhow::Result<crate::dirs::Dirs> {
    canonicalize_persistent_roots(config)?;
    canonicalize_available_shared_cache(config);
    if !config.storage.transcode_dir.as_os_str().is_empty() {
        canonicalize_configured_dir(&mut config.storage.transcode_dir, "transcode scratch")?;
    }
    // This dispatch preflight runs before `select_daemon_store` owns the
    // authoritative daemon lock. It may create/resolve roots and reject unsafe
    // overlap, but must not clear a live daemon's scratch.
    let shared_cache = existing_shared_cache_roots(config);
    let (dirs, _) = prepare_storage_dirs(&config.storage, None, &shared_cache, &[])?;
    if let Some((shared_label, shared_root)) = shared_cache.first().copied() {
        ensure_configured_roots_disjoint(
            "authoritative data root",
            &config.storage.data_dir,
            shared_label,
            shared_root,
        )?;
        if !config.storage.cache_dir.as_os_str().is_empty() {
            ensure_configured_roots_disjoint(
                "configured persistent cache root",
                &config.storage.cache_dir,
                shared_label,
                shared_root,
            )?;
        }
    }
    canonicalize_and_validate_credential_key(config, &dirs)?;
    Ok(dirs)
}

fn scratch_marker_contents(storage: &StorageConfig) -> String {
    format!(
        "{TRANSCODE_SCRATCH_MARKER_VERSION}\nowner={:?}\n",
        storage.data_dir.as_os_str()
    )
}

fn claim_explicit_scratch(
    storage: &StorageConfig,
    scratch: &std::path::Path,
    protected: &[plurx_core::fs_secure::FileIdentity],
    held: &[PathBuf],
) -> anyhow::Result<()> {
    let expected = scratch_marker_contents(storage);
    plurx_core::fs_secure::claim_and_clear_owned_scratch_with_protected_blocking(
        scratch,
        TRANSCODE_SCRATCH_MARKER,
        expected.as_bytes(),
        protected,
        held,
    )
    .with_context(|| {
        format!(
            "claiming and securely clearing transcode scratch {}",
            scratch.display()
        )
    })
}

fn canonicalized_managed_dir(path: &std::path::Path, label: &str) -> anyhow::Result<PathBuf> {
    let mut path = path.to_owned();
    canonicalize_configured_dir(&mut path, label)?;
    Ok(path)
}

fn ensure_configured_roots_disjoint(
    first_label: &str,
    first: &std::path::Path,
    second_label: &str,
    second: &std::path::Path,
) -> anyhow::Result<()> {
    let first_identity = plurx_core::fs_secure::directory_identity_nofollow_blocking(first)
        .with_context(|| format!("opening {first_label} identity {}", first.display()))?;
    let second_identity = plurx_core::fs_secure::directory_identity_nofollow_blocking(second)
        .with_context(|| format!("opening {second_label} identity {}", second.display()))?;
    let source_alias =
        plurx_core::fs_secure::directory_source_ancestry_alias_blocking(first, second)
            .with_context(|| {
                format!(
                    "proving {first_label} {} is source-disjoint from {second_label} {}",
                    first.display(),
                    second.display()
                )
            })?;
    anyhow::ensure!(
        !first.starts_with(second)
            && !second.starts_with(first)
            && !first_identity.same_inode(second_identity)
            && !source_alias,
        "{first_label} {} overlaps {second_label} {}; configured storage roots must be disjoint",
        first.display(),
        second.display()
    );
    Ok(())
}

pub(super) fn ensure_distinct_storage_identities(
    scratch: &std::path::Path,
    persistent: &[(&str, &std::path::Path)],
    allow_scratch_inside_authority: bool,
) -> anyhow::Result<Vec<plurx_core::fs_secure::FileIdentity>> {
    let scratch_identity = plurx_core::fs_secure::directory_identity_nofollow_blocking(scratch)
        .with_context(|| format!("opening transcode scratch identity {}", scratch.display()))?;
    let mut identities = Vec::with_capacity(persistent.len());
    for (label, path) in persistent {
        let identity = plurx_core::fs_secure::directory_identity_nofollow_blocking(path)
            .with_context(|| format!("opening {label} identity {}", path.display()))?;
        anyhow::ensure!(
            !identity.same_inode(scratch_identity),
            "transcode scratch {} aliases {label} {}; cleanup roots must have distinct filesystem identities",
            scratch.display(),
            path.display()
        );
        anyhow::ensure!(
            !identities
                .iter()
                .any(|prior: &plurx_core::fs_secure::FileIdentity| prior.same_inode(identity)),
            "{label} {} aliases another authoritative or persistent storage root",
            path.display()
        );
        identities.push(identity);
    }
    let scratch_ancestors =
        plurx_core::fs_secure::directory_ancestor_identities_nofollow_blocking(scratch)
            .with_context(|| format!("walking transcode scratch ancestry {}", scratch.display()))?;
    for (index, ((label, path), identity)) in persistent.iter().zip(&identities).enumerate() {
        let ancestors =
            plurx_core::fs_secure::directory_ancestor_identities_nofollow_blocking(path)
                .with_context(|| format!("walking {label} ancestry {}", path.display()))?;
        anyhow::ensure!(
            !ancestors
                .iter()
                .any(|ancestor| ancestor.same_inode(scratch_identity)),
            "{label} {} is inside the transcode scratch identity {}; cleanup roots must be disjoint",
            path.display(),
            scratch.display()
        );
        if index != 0 || !allow_scratch_inside_authority {
            anyhow::ensure!(
                !scratch_ancestors
                    .iter()
                    .any(|ancestor| ancestor.same_inode(*identity)),
                "transcode scratch {} is inside {label} identity {}; cleanup roots must be disjoint",
                scratch.display(),
                path.display()
            );
        }
        if index != 0 || !allow_scratch_inside_authority {
            anyhow::ensure!(
                !plurx_core::fs_secure::directory_source_ancestry_alias_blocking(scratch, path)
                    .with_context(|| {
                        format!(
                            "proving transcode scratch {} is source-disjoint from {label} {}",
                            scratch.display(),
                            path.display()
                        )
                    })?,
                "transcode scratch {} and {label} {} overlap through filesystem source ancestry; bind-mounted cleanup roots must be disjoint",
                scratch.display(),
                path.display()
            );
        }
    }
    let data_ancestors =
        plurx_core::fs_secure::directory_ancestor_identities_nofollow_blocking(persistent[0].1)
            .with_context(|| {
                format!(
                    "walking authoritative data ancestry {}",
                    persistent[0].1.display()
                )
            })?;
    for ((label, path), identity) in persistent.iter().zip(&identities).skip(1) {
        anyhow::ensure!(
            !data_ancestors
                .iter()
                .any(|ancestor| ancestor.same_inode(*identity)),
            "authoritative data root {} is inside {label} identity {}; database and cache ownership must be disjoint",
            persistent[0].1.display(),
            path.display()
        );
    }
    Ok(identities)
}

pub(super) fn prepare_storage_dirs(
    storage: &StorageConfig,
    cleanup: Option<&StartupScratchCleanup>,
    extra_persistent: &[(&str, &std::path::Path)],
    extra_protected: &[plurx_core::fs_secure::FileIdentity],
) -> anyhow::Result<(crate::dirs::Dirs, Vec<plurx_core::fs_secure::FileIdentity>)> {
    let configured = configured_dirs(storage);
    let artwork = canonicalized_managed_dir(&configured.artwork, "artwork cache")?;
    let cache = canonicalized_managed_dir(&configured.cache, "transcode cache")?;
    let subs = canonicalized_managed_dir(&configured.subs, "subtitle cache")?;
    let runtime_cache =
        canonicalized_managed_dir(&configured.runtime_cache, "ffmpeg runtime cache")?;
    let renditions = canonicalized_managed_dir(&configured.renditions, "VOD rendition cache")?;
    let explicit_scratch = !storage.transcode_dir.as_os_str().is_empty();
    let transcode_identity = canonicalized_managed_dir(&configured.transcode, "transcode scratch")?;
    if !explicit_scratch {
        let metadata = std::fs::symlink_metadata(&configured.transcode).with_context(|| {
            format!(
                "inspecting legacy transcode scratch {}",
                configured.transcode.display()
            )
        })?;
        anyhow::ensure!(
            !metadata.file_type().is_symlink(),
            "legacy transcode scratch {} is a symlink; configure an explicit empty scratch root so plurx can bind and verify ownership",
            configured.transcode.display()
        );
    }

    anyhow::ensure!(
        !storage.data_dir.starts_with(&transcode_identity),
        "transcode scratch {} contains authoritative data root {}; choose a child or separate directory",
        transcode_identity.display(),
        storage.data_dir.display()
    );
    for persistent in [&artwork, &cache, &subs, &runtime_cache, &renditions] {
        anyhow::ensure!(
            !storage.data_dir.starts_with(persistent),
            "authoritative data root {} is inside managed persistent cache path {}; database and cache ownership must be disjoint",
            storage.data_dir.display(),
            persistent.display()
        );
        anyhow::ensure!(
            !persistent.starts_with(&transcode_identity),
            "transcode scratch {} contains persistent cache path {}; startup would erase durable bytes",
            transcode_identity.display(),
            persistent.display()
        );
        anyhow::ensure!(
            !transcode_identity.starts_with(persistent),
            "transcode scratch {} is inside persistent cache path {}; cleanup and cache sweeping must use disjoint roots",
            transcode_identity.display(),
            persistent.display()
        );
    }
    let mut persistent = vec![
        ("authoritative data root", storage.data_dir.as_path()),
        ("artwork cache", artwork.as_path()),
        ("transcode cache", cache.as_path()),
        ("subtitle cache", subs.as_path()),
        ("ffmpeg runtime cache", runtime_cache.as_path()),
        ("VOD rendition cache", renditions.as_path()),
    ];
    if !storage.cache_dir.as_os_str().is_empty() {
        persistent.push((
            "configured persistent cache root",
            storage.cache_dir.as_path(),
        ));
    }
    persistent.extend_from_slice(extra_persistent);
    #[cfg(windows)]
    {
        plurx_core::fs_secure::require_mutable_volume_blocking(&transcode_identity).with_context(
            || {
                format!(
                    "checking mutable Windows volume for transcode scratch {}",
                    transcode_identity.display()
                )
            },
        )?;
        for (label, path) in &persistent {
            plurx_core::fs_secure::require_mutable_volume_blocking(path).with_context(|| {
                format!(
                    "checking mutable Windows volume for {label} {}",
                    path.display()
                )
            })?;
        }
    }
    let mut protected =
        ensure_distinct_storage_identities(&transcode_identity, &persistent, !explicit_scratch)?;
    protected.extend_from_slice(extra_protected);
    if let Some(held) = cleanup
        .filter(|_| explicit_scratch)
        .and_then(StartupScratchCleanup::held)
    {
        claim_explicit_scratch(storage, &transcode_identity, &protected, held)?;
    }
    Ok((
        crate::dirs::Dirs {
            artwork,
            transcode: if explicit_scratch {
                transcode_identity
            } else {
                configured.transcode
            },
            cache,
            subs,
            runtime_cache,
            renditions,
        },
        protected,
    ))
}

fn canonicalize_persistent_roots(config: &mut Config) -> anyhow::Result<()> {
    canonicalize_configured_dir(&mut config.storage.data_dir, "data")?;
    if !config.storage.cache_dir.as_os_str().is_empty() {
        canonicalize_configured_dir(&mut config.storage.cache_dir, "persistent cache")?;
    }
    Ok(())
}

fn canonicalize_and_validate_credential_key(
    config: &mut Config,
    dirs: &crate::dirs::Dirs,
) -> anyhow::Result<()> {
    if !config.cluster.credential_key_file.as_os_str().is_empty() {
        let configured = config.cluster.credential_key_file.clone();
        let name = configured
            .file_name()
            .context("configured credential key path has no filename")?;
        let parent = configured
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let parent = std::fs::canonicalize(parent).with_context(|| {
            format!(
                "canonicalizing configured credential key parent {}",
                parent.display()
            )
        })?;
        config.cluster.credential_key_file = parent.join(name);
    }
    let key = config.cluster.credential_key_path(&config.storage.data_dir);
    let mut forbidden = vec![
        ("transcode scratch", dirs.transcode.as_path()),
        ("artwork cache", dirs.artwork.as_path()),
        ("transcode cache", dirs.cache.as_path()),
        ("subtitle cache", dirs.subs.as_path()),
    ];
    if !config.storage.cache_dir.as_os_str().is_empty() {
        forbidden.push((
            "configured persistent cache root",
            config.storage.cache_dir.as_path(),
        ));
    }
    if !config.cluster.shared_cache_dir.as_os_str().is_empty() {
        forbidden.push((
            "verified shared cache root",
            config.cluster.shared_cache_dir.as_path(),
        ));
    }
    for (label, root) in forbidden {
        anyhow::ensure!(
            !key.starts_with(root),
            "authoritative credential key {} is inside {label} {}; choose durable storage outside all managed cache and scratch roots",
            key.display(),
            root.display()
        );
    }
    Ok(())
}

/// Lay out the configured storage roots and clear session scratch, except for
/// the entries a recovered resource obligation still holds.
///
/// Which of these persists is load-bearing. Startup clears partial session
/// scratch around the paths recorded for a held obligation, so one unsettled
/// job never keeps every other job's leftovers on disk. Finished
/// transcodes, extracted subtitles, ffmpeg runtime
/// data, and persistent VOD renditions are explicit siblings so each path is
/// canonicalized and fenced before scratch cleanup. In particular, never
/// derive siblings from the resolved target of a legacy transcode-cache
/// symlink: that silently moves paths that were not configured to move.
use crate::dirs::configured_dirs;

/// Warn when `storage.cache_dir` leaves the previous cache stranded.
///
/// Setting it switches wholesale from `<data_dir>/{artwork,cache/{transcode,
/// subs,runtime,renditions}}` to the same children under `<cache_dir>`.
/// Nothing migrates what is already there and nothing sweeps it afterwards,
/// so the old bytes stop being read without becoming reclaimable — including
/// completed offline packages and admitted VOD renditions.
/// This warns rather than refuses: the new root is the operator's explicit
/// choice, and a warning is what tells them the old one still costs disk.
fn warn_if_cache_dir_orphans_legacy_bytes(storage: &StorageConfig, dirs: &crate::dirs::Dirs) {
    if storage.cache_dir.as_os_str().is_empty() {
        return;
    }
    let active = [
        dirs.artwork.as_path(),
        dirs.cache.as_path(),
        dirs.subs.as_path(),
        dirs.runtime_cache.as_path(),
        dirs.renditions.as_path(),
    ];
    let legacy = [
        ("artwork", storage.data_dir.join("artwork")),
        (
            "finished transcodes",
            storage.data_dir.join("cache").join("transcode"),
        ),
        (
            "extracted subtitles",
            storage.data_dir.join("cache").join("subs"),
        ),
        (
            "ffmpeg runtime cache",
            storage.data_dir.join("cache").join("runtime"),
        ),
        (
            "admitted VOD renditions",
            storage.data_dir.join("cache").join("renditions"),
        ),
    ];
    let stranded: Vec<String> = legacy
        .iter()
        .filter(|(_, path)| {
            // A cache_dir pointed back inside data_dir can make a legacy path
            // and its replacement the same directory; that is not orphaned.
            !active.iter().any(|configured| configured == path)
                && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
        })
        .map(|(label, path)| format!("{label} in {}", path.display()))
        .collect();
    if stranded.is_empty() {
        return;
    }
    tracing::warn!(
        target: "plurxd",
        cache_dir = %storage.cache_dir.display(),
        data_dir = %storage.data_dir.display(),
        stranded = %stranded.join(", "),
        "storage.cache_dir moved the node-local caches, but the previous cache under \
         data_dir still holds entries. They are no longer read or swept, including any \
         completed offline packages and admitted VOD renditions; move persistent entries \
         under the new cache root and delete or regenerate the old ffmpeg runtime cache"
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartupScratchCleanup {
    Clear,
    /// Clear everything except these paths, which recovered jobs still hold.
    ClearExceptHeld(Vec<PathBuf>),
    /// What recovered jobs hold cannot be read, so any entry may be theirs.
    PreserveAll,
}

impl StartupScratchCleanup {
    /// The paths to leave in place, or `None` when nothing may be cleared.
    fn held(&self) -> Option<&[PathBuf]> {
        match self {
            Self::Clear => Some(&[]),
            Self::ClearExceptHeld(held) => Some(held),
            Self::PreserveAll => None,
        }
    }
}

#[cfg(test)]
pub(super) fn create_dirs_for_config(config: &Config) -> anyhow::Result<crate::dirs::Dirs> {
    create_dirs_for_config_with_runtime(config, None)
}

pub(super) fn create_dirs_for_config_with_runtime(
    config: &Config,
    runtime: Option<&plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
) -> anyhow::Result<crate::dirs::Dirs> {
    // An obligation declares every path it may write before it acquires
    // anything, so the clear can leave exactly those in place.
    let cleanup = match runtime.map(|runtime| runtime.held_recovered_paths()) {
        None => StartupScratchCleanup::Clear,
        Some(Some(held)) if held.is_empty() => StartupScratchCleanup::Clear,
        Some(Some(held)) => StartupScratchCleanup::ClearExceptHeld(held),
        Some(None) => {
            tracing::warn!(
                target: "plurxd::resource_runtime",
                "recovered job custody cannot be read; leaving all transcode scratch in place"
            );
            StartupScratchCleanup::PreserveAll
        }
    };
    let key_path = config.cluster.credential_key_path(&config.storage.data_dir);
    let key_identity = plurx_core::fs_secure::regular_file_identity_nofollow_blocking(&key_path)
        .with_context(|| {
            format!(
                "opening authoritative credential key identity {} after store selection",
                key_path.display()
            )
        })?;
    let shared_cache = existing_shared_cache_roots(config);
    create_dirs_for_storage_with_protected_policy(
        &config.storage,
        &shared_cache,
        &[key_identity],
        cleanup,
    )
}

pub(super) fn create_dirs_for_storage_with_protected_policy(
    storage: &StorageConfig,
    extra_persistent: &[(&str, &std::path::Path)],
    extra_protected: &[plurx_core::fs_secure::FileIdentity],
    cleanup: StartupScratchCleanup,
) -> anyhow::Result<crate::dirs::Dirs> {
    let mut normalized = storage.clone();
    canonicalize_configured_dir(&mut normalized.data_dir, "data")?;
    #[cfg(windows)]
    plurx_core::fs_secure::harden_private_path_blocking(&normalized.data_dir, true).with_context(
        || {
            format!(
                "protecting managed service data {} for owner and SYSTEM",
                normalized.data_dir.display()
            )
        },
    )?;
    if !normalized.cache_dir.as_os_str().is_empty() {
        canonicalize_configured_dir(&mut normalized.cache_dir, "persistent cache")?;
    }
    if !normalized.transcode_dir.as_os_str().is_empty() {
        canonicalize_configured_dir(&mut normalized.transcode_dir, "transcode scratch")?;
    }
    // `run` calls this only after `select_daemon_store` has acquired and
    // retained the data-directory daemon lock, so this is the single startup
    // point authorized to clear scratch.
    let (dirs, protected) = prepare_storage_dirs(
        &normalized,
        Some(&cleanup),
        extra_persistent,
        extra_protected,
    )?;
    let crate::dirs::Dirs {
        artwork,
        transcode,
        cache,
        subs,
        runtime_cache,
        renditions,
    } = dirs;
    // On a clean start, explicit scratch was claimed and cleared by
    // `prepare_storage_dirs` through one retained no-follow descriptor.
    // Legacy scratch receives the same descriptor-relative cleanup. Entries a
    // recovered obligation holds stay in both layouts.
    if let Some(held) = cleanup
        .held()
        .filter(|_| normalized.transcode_dir.as_os_str().is_empty())
    {
        plurx_core::fs_secure::clear_scratch_with_protected_blocking(&transcode, &protected, held)
            .with_context(|| {
                format!(
                    "securely clearing legacy transcode scratch {}",
                    transcode.display()
                )
            })?;
    }
    // A copy range's payload, shared or local, was in the scratch cleared
    // above. Its checkpoint manifests are under the data directory and are
    // orphans of the same dead ranges: no range is resumed and nothing reads
    // a manifest back. They go at the same point, under the same daemon
    // lock. A failure leaves unread files behind and costs no boot.
    if let Err(error) = crate::copyrange::reap_range_manifests(&normalized.data_dir) {
        tracing::warn!(
            %error,
            "manifests of a previous process's copy ranges were not removed"
        );
    }
    let dirs = crate::dirs::Dirs {
        artwork,
        transcode,
        cache,
        subs,
        runtime_cache,
        renditions,
    };
    warn_if_cache_dir_orphans_legacy_bytes(&normalized, &dirs);
    Ok(dirs)
}

//! Startup custody composition precedes generic cleanup and ordinary serving.
use std::sync::Arc;

use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::config::Config;

use crate::startup_store::StartupStore;

#[path = "resource_runtime_startup.rs"]
mod startup;

/// Open resource custody over whichever store startup selected.
pub(crate) async fn open_before_cleanup(
    selected: &mut StartupStore,
    config: &Config,
) -> anyhow::Result<Option<Arc<NodeResourceRuntime>>> {
    crate::vodserve::resource_startup::open_before_cleanup(
        config,
        || startup::shared_roots(config),
        |data_dir, excluded_roots, installation| {
            selected.resource_custody_options(data_dir, excluded_roots, installation)
        },
    )
    .await
}

#[cfg(test)]
use crate::vodserve::resource_startup::installation_context;
#[cfg(all(test, target_os = "linux"))]
use crate::vodserve::resource_startup::parse_native_leaf_limits;
#[cfg(test)]
use plurx_core::resource_custody::InstallationContext;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn native_leaf_limit_override_requires_both_finite_dimensions() {
        let limits = parse_native_leaf_limits("1048576,8").expect("finite tuple");
        assert_eq!(limits.memory_bytes(), 1048576);
        assert_eq!(limits.tasks(), 8);
        for invalid in ["", "1048576", "0,8", "1048576,0", "max,8", "1048576,4,8"] {
            assert!(parse_native_leaf_limits(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn any_existing_namespace_is_existing_not_a_first_installation_retry() {
        let root = crate::test_tempdir().expect("namespace fixture");
        assert_eq!(
            installation_context(root.path()).expect("new namespace"),
            InstallationContext::FirstInstallation
        );
        let namespace = root.path().join("resource-custody");
        std::fs::create_dir(&namespace).expect("empty but existing namespace");
        assert_eq!(
            installation_context(root.path()).expect("existing namespace"),
            InstallationContext::Existing
        );
        std::fs::remove_dir(&namespace).expect("remove empty fixture only");
        std::fs::write(&namespace, b"not a directory").expect("malformed namespace fixture");
        assert_eq!(
            installation_context(root.path()).expect("malformed exists"),
            InstallationContext::Existing
        );
    }

    #[test]
    fn recovered_obligations_preserve_both_managed_scratch_layouts() {
        for explicit in [false, true] {
            let root = crate::test_tempdir().expect("scratch fixture");
            let mut storage = plurx_core::config::StorageConfig {
                data_dir: root.path().join("data"),
                ..Default::default()
            };
            if explicit {
                storage.transcode_dir = root.path().join("scratch");
            }
            let dirs = crate::create_dirs_for_storage_with_protected_policy(
                &storage,
                &[],
                &[],
                crate::StartupScratchCleanup::Clear,
            )
            .expect("initial clean scratch claim");
            let live_tv = dirs.transcode.join("live-tv").join("live-tv-old");
            std::fs::create_dir_all(&live_tv).expect("retained Live TV directory");
            let retained = [
                dirs.transcode.join("retained-native-entry"),
                live_tv.join("retained-tv-segment"),
                dirs.renditions.join("retained-rendition"),
            ];
            for path in &retained {
                std::fs::write(path, b"original native bytes").expect("retained fixture");
            }
            crate::create_dirs_for_storage_with_protected_policy(
                &storage,
                &[],
                &[],
                crate::StartupScratchCleanup::PreserveRecovered,
            )
            .expect("preserve scratch with old obligations");
            for path in retained {
                assert_eq!(
                    std::fs::read(path).expect("original entry remains"),
                    b"original native bytes"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn dangling_namespace_symlink_is_not_absent_authority() {
        let root = crate::test_tempdir().expect("namespace fixture");
        std::os::unix::fs::symlink("absent-target", root.path().join("resource-custody"))
            .expect("dangling namespace fixture");
        assert_eq!(
            installation_context(root.path()).expect("symlink exists without following"),
            InstallationContext::Existing
        );
    }
}

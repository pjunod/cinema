//! Remove a native per-user macOS installation while keeping the library.
//!
//! The daemon stops through the same committed clean-stop journal as
//! `plurx-control stop`; nothing is force-killed. Removal then runs in an
//! order a rerun can resume: the launchd job, its login registration, the
//! app, the runtime tree, and the installation record last. While the record
//! exists every step tolerates an already-removed item.
use crate::{
    controller,
    installation::{home_for, InstallMethod, InstallationV1},
    protocol::{ControlResultV1, ErrorCode, Operation},
    supervisor,
    transaction::{self, Phase, TransactionStore},
    Error, Result,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const APP: &str = "Plurx Server.app";
const LOGIN_PLIST: &str = "com.plurx.plurxd.plist";

pub fn uninstall(i: &InstallationV1, record: &Path) -> Result<ControlResultV1> {
    if i.method != InstallMethod::MacosNative {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "uninstall removes a native macOS installation; packaged Linux installs use the package manager",
        ));
    }
    controller::require_owner(i)?;
    let home = home_for(i.owner_uid)?;
    // A daemon running under an unfinished restart or upgrade needs that
    // journal settled before it can be stopped through its own.
    if supervisor::observe(i)?.process.is_some() {
        crate::native::settle_unfinished(i)?;
    }
    let store = TransactionStore::locked(i)?;
    stop(i, &store)?;
    // Launchd may respawn the job until bootout. Holding the launch lock
    // proves no daemon is alive and refuses any start until removal ends.
    let _launch = crate::launch_lock::acquire_for_installation(i)?;
    let mut removed = Vec::new();
    let mut kept = Vec::new();

    let target = format!("{}/{}", i.service.domain, i.service.name);
    let (code, _) = supervisor::output(
        supervisor::LAUNCHCTL,
        &["print".into(), target.clone()],
        Duration::from_secs(2),
    )?;
    if code != 113 {
        // The job exited through the clean stop (or never started); bootout
        // only unregisters it so launchd stops respawning a removed program.
        let (code, text) = supervisor::output(
            supervisor::LAUNCHCTL,
            &["bootout".into(), target.clone()],
            Duration::from_secs(10),
        )?;
        if code != 0 && code != 113 && code != 3 {
            return Err(Error::new(
                ErrorCode::Unavailable,
                format!(
                    "launchctl bootout {target} failed (exit {code}): {}",
                    text.trim()
                ),
            ));
        }
        removed.push(format!("launchd job {target}"));
    }

    if let Some(login) = i.paths.login_plist.as_ref() {
        match login_plist_is_ours(i, login)? {
            Some(true) => {
                remove_file(login)?;
                removed.push(login.display().to_string());
            }
            Some(false) => kept.push(format!(
                "{} (not the managed registration; remove it yourself if unwanted)",
                login.display()
            )),
            None => {}
        }
    }

    let apps = home.join("Applications");
    let app = apps.join(APP);
    quit_tray(&app);
    if remove_tree(&app, i.owner_uid)? {
        removed.push(app.display().to_string());
    }
    if let Ok(entries) = std::fs::read_dir(&apps) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".Plurx-retained-") || name.starts_with(".Plurx-incoming-") {
                remove_tree(&entry.path(), i.owner_uid)?;
            }
        }
    }

    // The runtime tree holds the journal and the store lock this process owns;
    // unlinking them while held is safe on macOS.
    let runtime = i.paths.runtime.clone();
    if runtime.file_name().and_then(|n| n.to_str()) != Some("runtime")
        || runtime.parent() != Some(i.paths.data.as_path())
    {
        return Err(Error::new(
            ErrorCode::InvalidInstallation,
            "runtime is not the managed directory inside the data directory",
        ));
    }
    if remove_tree(&runtime, i.owner_uid)? {
        removed.push(runtime.display().to_string());
    }
    drop(store);

    remove_file(record)?;
    removed.push(record.display().to_string());
    kept.push(format!(
        "{} (library, config and keys)",
        i.paths.data.display()
    ));
    kept.push(i.paths.log.display().to_string());
    Ok(ControlResultV1::Uninstalled { removed, kept })
}

/// Stop through the committed clean-stop journal. An unresolved earlier
/// journal already holds daemon startup; with no daemon process the
/// installation is removed underneath it, since its runtime goes too.
fn stop(i: &InstallationV1, store: &TransactionStore) -> Result<()> {
    let observed = supervisor::observe(i)?;
    if let Some(active) = store.active()?.filter(|j| !j.terminal()) {
        if observed.process.is_some() {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                format!(
                    "transaction {} at {:?} is running a daemon; run its recovery, then uninstall",
                    active.transaction_id, active.phase
                ),
            ));
        }
        return Ok(());
    }
    if observed.process.is_none() && observed.stopped() {
        return Ok(());
    }
    let mut j = store.create(i, Operation::Stop, None)?;
    let result = (|| {
        transaction::stop_clean(i, store, &mut j)?;
        j.transition(Phase::Committed)?;
        j.start_permit_expires = None;
        store.save(&j)
    })();
    if let Err(e) = &result {
        controller::record_failure(store, &mut j, e)?;
    }
    result
}

/// `Some(true)`: the managed registration (canonical bytes, or a plist that
/// launches this installation's runtime). `Some(false)`: someone else's.
/// `None`: absent.
fn login_plist_is_ours(i: &InstallationV1, login: &Path) -> Result<Option<bool>> {
    if login.file_name().and_then(|n| n.to_str()) != Some(LOGIN_PLIST) {
        return Ok(Some(false));
    }
    match supervisor::launchd_login_registered(i) {
        Ok(true) => return Ok(Some(true)),
        Ok(false) => return Ok(None),
        Err(e) if e.code == ErrorCode::PolicyConflict => {}
        // The canonical copy lives in the runtime; a rerun may find it gone.
        Err(_) => {}
    }
    let bytes = match std::fs::symlink_metadata(login) {
        Ok(m) if m.file_type().is_file() => std::fs::read(login)?,
        Ok(_) => return Ok(Some(false)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let runtime = i.paths.runtime.join("control/plurx-service-launch");
    let needle = runtime.to_string_lossy();
    Ok(Some(
        String::from_utf8_lossy(&bytes).contains(needle.as_ref()),
    ))
}

/// Ask the menu bar app running from `app` to quit and wait briefly.
fn quit_tray(app: &Path) {
    let executable = app.join("Contents/MacOS");
    let pattern = executable.to_string_lossy().into_owned();
    let Ok((0, pids)) = supervisor::output(
        "/usr/bin/pgrep",
        &[
            "-U".into(),
            unsafe { libc::getuid() }.to_string(),
            "-f".into(),
            pattern,
        ],
        Duration::from_secs(2),
    ) else {
        return;
    };
    let pids: Vec<i32> = pids.lines().filter_map(|l| l.trim().parse().ok()).collect();
    for pid in &pids {
        unsafe { libc::kill(*pid, libc::SIGTERM) };
    }
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until && pids.iter().any(|p| unsafe { libc::kill(*p, 0) } == 0) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Remove an owned real directory. Symbolic links inside are unlinked, never
/// followed. Returns whether anything was there.
fn remove_tree(path: &PathBuf, owner: u32) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(m) if !m.file_type().is_dir() => {
            return Err(Error::new(
                ErrorCode::InvalidInstallation,
                format!("{} is not a directory", path.display()),
            ))
        }
        Ok(_) => {}
    }
    crate::secure_fs::open_dir(path, owner)?;
    std::fs::remove_dir_all(path)?;
    Ok(true)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub(crate) fn installation(scratch: &Path) -> InstallationV1 {
        let uid = crate::installation::native_uid();
        let data = scratch.join("data");
        let runtime = data.join("runtime");
        serde_json::from_value(serde_json::json!({
            "schema_version": 1, "installation_id": uuid::Uuid::new_v4().to_string(),
            "method": "macos-native", "owner_uid": uid, "service_uid": uid,
            "architecture": crate::installation::native_architecture().expect("native architecture"),
            "desktop_installed": true, "repository": crate::installation::REPOSITORY,
            "current_version": "0.7.0", "current_tag": "v0.7.0",
            "current_commit": "a".repeat(40), "controller_protocol": 1,
            "trust_key_ids": [], "last_transaction_id": null,
            "paths": {"state": runtime.join("control"), "runtime": runtime,
                "socket": runtime.join("control/desktop-control.sock"),
                "config": data.join("plurx.toml"), "data": data,
                "log": scratch.join("plurxd.log"),
                "canonical_plist": scratch.join("data/runtime/control/com.plurx.plurxd.plist"),
                "login_plist": scratch.join("Library/LaunchAgents/com.plurx.plurxd.plist")},
            "service": {"kind": "launchd", "name": crate::installation::LAUNCH_LABEL,
                "domain": format!("gui/{uid}")},
            "browser_origin": "http://127.0.0.1:32400"
        }))
        .expect("installation fixture")
    }

    /// A private scratch root under the workspace target, removed by the test.
    fn scratch() -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/desktop-uninstall-tests")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).expect("scratch");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("private scratch");
        root.canonicalize().expect("canonical scratch")
    }

    #[test]
    fn login_registration_is_removed_only_when_it_launches_this_runtime() {
        let root = scratch();
        let i = installation(&root);
        let login = i.paths.login_plist.clone().expect("login plist");
        assert_eq!(login_plist_is_ours(&i, &login).expect("absent"), None);
        std::fs::create_dir_all(login.parent().expect("agents")).expect("LaunchAgents");
        let ours = format!(
            "<plist><dict><key>ProgramArguments</key><array><string>{}</string></array></dict></plist>",
            i.paths.runtime.join("control/plurx-service-launch").display()
        );
        std::fs::write(&login, ours).expect("managed registration");
        assert_eq!(login_plist_is_ours(&i, &login).expect("ours"), Some(true));
        std::fs::write(
            &login,
            "<plist><dict><key>ProgramArguments</key><array><string>/opt/homebrew/bin/plurxd</string></array></dict></plist>",
        )
        .expect("foreign registration");
        assert_eq!(
            login_plist_is_ours(&i, &login).expect("foreign"),
            Some(false)
        );
    }

    #[test]
    fn tree_removal_never_follows_a_link_and_tolerates_a_rerun() {
        let root = scratch();
        let uid = crate::installation::native_uid();
        let outside = root.join("outside");
        std::fs::create_dir(&outside).expect("outside");
        std::fs::write(outside.join("keep"), b"library").expect("kept file");
        let link = root.join("Plurx Server.app");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        remove_tree(&link, uid).expect_err("a linked app is not removed through");
        assert!(outside.join("keep").exists());
        std::fs::remove_file(&link).expect("unlink");

        let app = root.join("Plurx Server.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).expect("app");
        std::os::unix::fs::symlink(&outside, app.join("Contents/library")).expect("inner link");
        assert!(remove_tree(&app, uid).expect("remove app"));
        assert!(!app.exists());
        assert!(
            outside.join("keep").exists(),
            "inner links are unlinked, not followed"
        );
        assert!(!remove_tree(&app, uid).expect("rerun"));
        std::fs::remove_dir_all(&root).expect("clean scratch");
    }
}

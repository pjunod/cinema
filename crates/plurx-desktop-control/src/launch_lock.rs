//! Read-only launch lock shared by the unprivileged wrapper and privileged worker.
//! The daemon inherits a shared lock across exec. Installation takes an exclusive
//! lock only AFTER verified clean exit, closing guard-to-exec races; it never
//! blocks on the lock, and retries only for the few seconds a holder may need
//! to finish exiting.
//!
//! The shared lock stands for one daemon generation and nothing else. It has to
//! cross the wrapper's exec, so the wrapper clears close-on-exec and names the
//! descriptor in `INHERITED_FD_ENV`; the daemon sets close-on-exec again
//! (`confine_inherited`) before it spawns anything. Without that every media
//! child the daemon starts shares the lock, and one that outlives the daemon
//! refuses the installation that follows its clean exit.
use crate::{
    installation::{InstallMethod, InstallationV1},
    protocol::ErrorCode,
    secure_fs, Error, Result,
};
use std::{
    fs::File,
    io::Write,
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::Path,
    time::{Duration, Instant},
};
const LOCK_NAME: &str = "launch.lock";
/// Names the shared-lock descriptor the wrapper leaves open across its exec.
pub const INHERITED_FD_ENV: &str = "PLURX_DESKTOP_LAUNCH_LOCK_FD";
/// How long installation waits for the stopped daemon's lock to be released.
/// The daemon is already proven gone; this covers only a holder's own exit.
const INSTALL_LOCK_WAIT: Duration = Duration::from_secs(5);
const INSTALL_LOCK_POLL: Duration = Duration::from_millis(100);
#[derive(Debug)]
pub struct StartLock {
    file: File,
}
impl StartLock {
    pub fn inherited_fd(&self) -> i32 {
        self.file.as_raw_fd()
    }
}
#[derive(Clone, Copy)]
struct LockPolicy {
    owner: u32,
    group: u32,
    mode: u32,
}
fn account_gid(uid: u32) -> Result<u32> {
    let mut account: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0u8; 16384];
    // SAFETY: held account/buffer/result storage, bounded buffer length.
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            &mut account,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 || found.is_null() || account.pw_uid != uid {
        return Err(Error::new(
            ErrorCode::InvalidInstallation,
            "launch-lock account identity is unavailable",
        ));
    }
    Ok(account.pw_gid)
}
fn policy(i: &InstallationV1) -> Result<LockPolicy> {
    let (account, mode) = match i.method {
        InstallMethod::LinuxDeb | InstallMethod::LinuxRpm => (i.service_uid, 0o440),
        // macOS state remains private to its native owner; no public traversal.
        InstallMethod::MacosNative => (i.owner_uid, 0o444),
        _ => {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "unmanaged launch-lock authority",
            ))
        }
    };
    Ok(LockPolicy {
        owner: i.owner_uid,
        group: account_gid(account)?,
        mode,
    })
}
fn validate_lock(dir: &secure_fs::SecureDir, file: &File, policy: LockPolicy) -> Result<()> {
    let held = file.metadata()?;
    let current = dir.open(LOCK_NAME)?.metadata()?;
    for metadata in [&held, &current] {
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != policy.owner
            || metadata.gid() != policy.group
            || metadata.mode() & 0o7777 != policy.mode
        {
            return Err(Error::new(ErrorCode::InvalidInstallation, "launch-lock owner/group/mode/type differs from native authority; repair only while stopped"));
        }
    }
    if held.dev() != current.dev() || held.ino() != current.ino() {
        return Err(Error::new(
            ErrorCode::InvalidInstallation,
            "launch-lock inode changed; no launch or installation authority",
        ));
    }
    Ok(())
}
pub fn initialize(i: &InstallationV1) -> Result<()> {
    let root = i.state_dir()?;
    let policy = policy(i)?;
    match root.open(LOCK_NAME) {
        Ok(file) => return validate_lock(&root, &file, policy),
        Err(error) if error.os_error == Some(libc::ENOENT) => (),
        Err(error) => return Err(error),
    }
    // A lock inode is never atomically replaced: doing so would sever existing
    // flock authority. Publish one exclusive-created inode and validate races.
    let name = c"launch.lock";
    let fd = unsafe {
        libc::openat(
            root.fd(),
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EEXIST) {
            return validate_lock(&root, &root.open(LOCK_NAME)?, policy);
        }
        return Err(error.into());
    }
    // SAFETY: successful exclusive openat returned this new owned descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(b"plurx-native-launch-lock-v1\n")?;
    let metadata = file.metadata()?;
    if (metadata.uid() != policy.owner || metadata.gid() != policy.group)
        && unsafe { libc::fchown(fd, policy.owner, policy.group) } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    if unsafe { libc::fchmod(fd, policy.mode as libc::mode_t) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    file.sync_all()?;
    if unsafe { libc::fsync(root.fd()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    validate_lock(&root, &file, policy)
}
pub fn acquire(i: &InstallationV1, exclusive: bool) -> Result<StartLock> {
    let dir = secure_fs::open_dir(&i.paths.state, i.owner_uid)?;
    let file = dir.open(LOCK_NAME)?;
    let policy = policy(i)?;
    validate_lock(&dir, &file, policy)?;
    // Linux is root:service-primary-group 0440, not world-readable. An arbitrary
    // local UID therefore cannot open this descriptor and hold flock(EX).
    let mode = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    if unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } != 0 {
        return Err(Error::new(
            ErrorCode::Busy,
            "daemon launch/installation lock is held; no conflicting mutation or start",
        ));
    }
    validate_lock(&dir, &file, policy)?;
    if !exclusive {
        // Keep shared protection across daemon exec and for that exact generation's lifetime.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
        if flags < 0
            || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, flags & !libc::FD_CLOEXEC) }
                < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(StartLock { file })
}
/// Duplicates a validated held descriptor for child inheritance, never an arbitrary path.
pub fn duplicate(lock: &StartLock) -> Result<File> {
    let fd = unsafe { libc::dup(lock.file.as_raw_fd()) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
/// The daemon's half of the inheritance. `fd` must be this installation's lock
/// inode under `state`; it is then marked close-on-exec so the shared lock ends
/// with this process and never travels into a child.
pub fn confine_inherited(fd: RawFd, state: &Path) -> Result<()> {
    let refuse = |message: &str| Error::new(ErrorCode::InvalidInstallation, message);
    if fd <= libc::STDERR_FILENO {
        return Err(refuse(
            "inherited launch-lock descriptor is a standard stream",
        ));
    }
    // SAFETY: zeroed stat is a valid out-parameter; fstat only reads the descriptor.
    let mut held: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut held) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let current = std::fs::symlink_metadata(state.join(LOCK_NAME))?;
    #[allow(clippy::unnecessary_cast)] // st_dev/st_ino widths differ by platform.
    let same_inode = held.st_dev as u64 == current.dev() && held.st_ino as u64 == current.ino();
    if !current.is_file() || !same_inode {
        return Err(refuse(
            "inherited launch-lock descriptor is not this installation's lock",
        ));
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
/// Confines the descriptor the wrapper named in `INHERITED_FD_ENV` and removes
/// the variable, so no child reads a number that is closed in it. Returns false
/// when no wrapper named one. Call before any thread or child exists.
pub fn confine_inherited_from_environment(state: &Path) -> Result<bool> {
    let Some(value) = std::env::var_os(INHERITED_FD_ENV) else {
        return Ok(false);
    };
    let fd = value
        .to_str()
        .and_then(|text| text.parse::<RawFd>().ok())
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidInstallation,
                "inherited launch-lock descriptor is not a number",
            )
        })?;
    confine_inherited(fd, state)?;
    std::env::remove_var(INHERITED_FD_ENV);
    Ok(true)
}
/// Exclusive installation lock after the daemon's verified clean exit. A holder
/// can only be a process still finishing its own exit, so wait briefly for it;
/// if the lock stays held, the refusal names the processes that hold it.
pub fn acquire_for_installation(i: &InstallationV1) -> Result<StartLock> {
    acquire_exclusive_within(i, INSTALL_LOCK_WAIT)
}
pub(crate) fn acquire_exclusive_within(i: &InstallationV1, wait: Duration) -> Result<StartLock> {
    let deadline = Instant::now() + wait;
    loop {
        match acquire(i, true).and_then(|lock| nothing_runs_from_runtime(i, lock)) {
            Err(error) if error.code == ErrorCode::UnsafeShutdown && Instant::now() < deadline => {
                std::thread::sleep(INSTALL_LOCK_POLL);
            }
            Err(error) if error.code == ErrorCode::Busy => {
                if Instant::now() >= deadline {
                    let holders = holders(&i.paths.state.join(LOCK_NAME));
                    return Err(Error::new(
                        ErrorCode::Busy,
                        format!("{}; open in {}", error.message, describe(&holders)),
                    ));
                }
                std::thread::sleep(INSTALL_LOCK_POLL);
            }
            other => return other,
        }
    }
}
/// The installer's own proof that the stopped server left nothing behind:
/// with the exclusive lock held no daemon can start, so a process still
/// executing from the installed runtime can only be one that outlived it.
/// Only a macOS native installation runs its media tools from that runtime;
/// Linux packages answer to systemd, which ends the unit's whole cgroup.
fn nothing_runs_from_runtime(i: &InstallationV1, lock: StartLock) -> Result<StartLock> {
    if i.method != InstallMethod::MacosNative {
        return Ok(lock);
    }
    let running = crate::descendants::runtime_processes(&i.paths.runtime)?;
    if running.is_empty() {
        return Ok(lock);
    }
    drop(lock);
    Err(Error::new(
        ErrorCode::UnsafeShutdown,
        format!(
            "the stopped server left {} running from its runtime; installation refused",
            crate::descendants::describe(&running)
        ),
    ))
}
fn describe(holders: &[(u32, String)]) -> String {
    if holders.is_empty() {
        return "a process this account cannot inspect".into();
    }
    holders
        .iter()
        .map(|(pid, name)| format!("{} (pid {pid})", printable(name)))
        .collect::<Vec<_>>()
        .join(", ")
}
/// A process chooses its own name; only plain characters reach the journal.
fn printable(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(32)
        .collect();
    if kept.is_empty() {
        "unnamed".into()
    } else {
        kept
    }
}
/// Best-effort diagnosis only: processes with the lock file open, never
/// authority for any decision. Reads link text and never follows a
/// descriptor, so a process's unreachable mount cannot stall the refusal.
#[cfg(target_os = "linux")]
fn holders(lock: &Path) -> Vec<(u32, String)> {
    let lock = std::fs::canonicalize(lock).unwrap_or_else(|_| lock.to_path_buf());
    let own = std::process::id();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own {
            continue;
        }
        let open = std::fs::read_dir(entry.path().join("fd"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .any(|target| target == lock);
        if open {
            let name = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
            found.push((pid, name.trim().to_string()));
        }
    }
    found
}
#[cfg(not(target_os = "linux"))]
fn holders(lock: &Path) -> Vec<(u32, String)> {
    let Some(lock) = lock.to_str() else {
        return Vec::new();
    };
    let args = ["-F".into(), "pc".into(), "--".into(), lock.into()];
    let Ok((_, text)) = crate::supervisor::output("/usr/sbin/lsof", &args, Duration::from_secs(10))
    else {
        return Vec::new();
    };
    let own = std::process::id();
    let mut found = Vec::new();
    let mut pid = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
        } else if let (Some(name), Some(process)) = (line.strip_prefix('c'), pid.take()) {
            if process != own {
                found.push((process, name.to_string()));
            }
        }
    }
    found
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::installation::native_uid;
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    fn fixture() -> (PathBuf, secure_fs::SecureDir, File, LockPolicy) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/desktop-lock-tests")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).expect("scratch");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("private scratch");
        let root = root.canonicalize().expect("canonical scratch");
        let dir = secure_fs::open_dir(&root, native_uid()).expect("fixture directory");
        dir.write(LOCK_NAME, b"fixture", 0o440)
            .expect("fixture inode");
        let file = dir.open(LOCK_NAME).expect("held inode");
        let metadata = file.metadata().expect("metadata");
        let policy = LockPolicy {
            owner: metadata.uid(),
            group: metadata.gid(),
            mode: 0o440,
        };
        (root, dir, file, policy)
    }
    #[test]
    fn launch_lock_rejects_replaced_inodes_instead_of_accepting_a_stale_fence() {
        let (root, dir, file, policy) = fixture();
        validate_lock(&dir, &file, policy).expect("original inode");
        std::fs::rename(root.join(LOCK_NAME), root.join("old.lock")).expect("retain old inode");
        dir.write(LOCK_NAME, b"replacement", 0o440)
            .expect("replacement fixture");
        assert!(validate_lock(&dir, &file, policy).is_err());
        std::fs::remove_dir_all(root).expect("remove scratch");
    }
    #[test]
    fn launch_lock_requires_exact_owner_and_trusted_service_group() {
        let (root, dir, file, policy) = fixture();
        assert!(validate_lock(
            &dir,
            &file,
            LockPolicy {
                group: policy.group.wrapping_add(1),
                ..policy
            }
        )
        .is_err());
        assert!(validate_lock(
            &dir,
            &file,
            LockPolicy {
                owner: policy.owner.wrapping_add(1),
                ..policy
            }
        )
        .is_err());
        std::fs::remove_dir_all(root).expect("remove scratch");
    }

    /// Parks a copy of this test binary when the stand-in tests launch it
    /// with `PLURX_PARKED_STAND_IN`: an executable that genuinely runs from
    /// the runtime tree on every platform (a copied system binary is refused
    /// by macOS code signing).
    #[test]
    #[ignore = "launched only as a stand-in media tool"]
    fn parked_stand_in() {
        if std::env::var_os("PLURX_PARKED_STAND_IN").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    fn macos_native(scratch: &Path) -> InstallationV1 {
        let uid = native_uid();
        let runtime = scratch.join("runtime");
        let i: InstallationV1 = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "installation_id": uuid::Uuid::new_v4().to_string(),
            "method": "macos-native", "owner_uid": uid, "service_uid": uid,
            "architecture": crate::installation::native_architecture().expect("native architecture"),
            "desktop_installed": true, "repository": crate::installation::REPOSITORY,
            "current_version": "0.7.0", "current_tag": "v0.7.0",
            "current_commit": "a".repeat(40), "controller_protocol": 1,
            "trust_key_ids": [], "last_transaction_id": null,
            "paths": {"state": runtime.join("control"), "runtime": runtime,
                "socket": scratch.join("socket"), "config": scratch.join("config"),
                "data": scratch.join("data"), "log": scratch.join("log")},
            "service": {"kind": "launchd", "name": crate::installation::LAUNCH_LABEL,
                "domain": format!("gui/{uid}")},
            "browser_origin": "http://127.0.0.1:32400"
        }))
        .expect("installation fixture");
        std::fs::create_dir_all(&i.paths.state).expect("state");
        std::fs::set_permissions(&i.paths.state, std::fs::Permissions::from_mode(0o700))
            .expect("private state");
        i
    }
    #[test]
    fn installation_refuses_and_names_a_process_still_running_from_the_runtime() {
        let (root, _, _, _) = fixture();
        let i = macos_native(&root);
        initialize(&i).expect("fixture launch lock");
        let tools = i.paths.runtime.join("versions/0.7.0/runtime");
        std::fs::create_dir_all(&tools).expect("runtime closure");
        let tool = tools.join("ffmpeg");
        std::fs::copy(std::env::current_exe().expect("test binary"), &tool)
            .expect("stand-in media tool");
        #[allow(
            clippy::disallowed_methods,
            reason = "fixture media tool that outlived its daemon; killed and reaped below"
        )]
        let mut survivor = std::process::Command::new(&tool)
            .args([
                "--exact",
                "launch_lock::tests::parked_stand_in",
                "--ignored",
            ])
            .env("PLURX_PARKED_STAND_IN", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("stand-in survivor");
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::descendants::runtime_processes(&i.paths.runtime)
            .expect("scan")
            .is_empty()
        {
            assert!(Instant::now() < deadline, "the stand-in never ran");
            std::thread::sleep(Duration::from_millis(20));
        }
        let refused = acquire_exclusive_within(&i, Duration::from_millis(300))
            .expect_err("a process still runs from the runtime");
        assert_eq!(refused.code, ErrorCode::UnsafeShutdown);
        assert!(
            refused
                .message
                .contains(&format!("(pid {})", survivor.id())),
            "{}",
            refused.message
        );
        survivor.kill().expect("end the stand-in");
        survivor.wait().expect("reap the stand-in");
        drop(acquire_exclusive_within(&i, Duration::from_secs(1)).expect("nothing left"));
        std::fs::remove_dir_all(root).expect("remove scratch");
    }
}

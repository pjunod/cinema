//! Collects the orphans a contained producer leaves to a daemon that is PID 1.
//!
//! When a producer's root ends before its descendants, the kernel hands those
//! to the init of the PID namespace. In a container that is the daemon. An
//! orphan nobody waits for stays a zombie, `pids.current` keeps counting it,
//! and its leaf never becomes extinct.
//!
//! Only an exited child that is proven to belong to one leaf is ever waited
//! for. The leaf's root is the sole child there that has another owner, and
//! the caller asks only after that owner has collected it.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Collect exited orphans for which `is_member` holds, if this process is the
/// init of its PID namespace. A child subreaper adopts orphans as well, but
/// only init has nobody above it who might collect them, and the daemon never
/// makes itself a subreaper. Any other process returns without looking.
pub(super) fn collect_as_init(
    is_member: impl Fn(libc::pid_t) -> io::Result<bool>,
) -> io::Result<usize> {
    if std::process::id() != 1 {
        return Ok(0);
    }
    collect(is_member)
}

/// The kernel offers no wait for "any child in this cgroup", and a look at any
/// child repeats the first waiting one, which may be another owner's. So that
/// look only decides whether to go on, and each process is then asked by pid.
/// One that is not an exited child of this process answers without effect.
fn collect(is_member: impl Fn(libc::pid_t) -> io::Result<bool>) -> io::Result<usize> {
    if exited_child(libc::P_ALL, 0, libc::WNOWAIT)?.is_none() {
        return Ok(0);
    }
    // A procfs of another PID namespace would give the numbers other meanings.
    if std::fs::read_link("/proc/self")?.to_str() != Some(&std::process::id().to_string()) {
        return Err(io::Error::other("procfs shows another PID namespace"));
    }
    let mut collected = 0;
    for entry in std::fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        if exited_child(libc::P_PID, pid, libc::WNOWAIT)?.is_some()
            && collect_member(pid, &is_member)?
        {
            collected += 1;
        }
    }
    Ok(collected)
}

/// The pidfd holds one process, whatever its number comes to mean. If that
/// process still waits to be collected after its membership was read by number,
/// the number was its own throughout, and the read was of this process.
fn collect_member(
    pid: libc::id_t,
    is_member: &impl Fn(libc::pid_t) -> io::Result<bool>,
) -> io::Result<bool> {
    let number = pid as libc::pid_t;
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, number, 0) };
    if descriptor < 0 {
        return gone(io::Error::last_os_error());
    }
    // SAFETY: a successful pidfd_open returns a new descriptor owned here.
    let original = unsafe { OwnedFd::from_raw_fd(descriptor as libc::c_int) };
    match is_member(number) {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(error) => return gone(error),
    }
    let descriptor = original.as_raw_fd() as libc::id_t;
    if exited_child(libc::P_PIDFD, descriptor, libc::WNOWAIT)? != Some(number) {
        return Ok(false);
    }
    Ok(exited_child(libc::P_PIDFD, descriptor, 0)? == Some(number))
}

/// A process its owner collected meanwhile is no orphan of ours.
fn gone(error: io::Error) -> io::Result<bool> {
    match error.raw_os_error() {
        Some(libc::ESRCH | libc::ENOENT) => Ok(false),
        _ => Err(error),
    }
}

/// The exited child a wait selects, if any. `WNOWAIT` in `flags` leaves it.
fn exited_child(
    kind: libc::idtype_t,
    id: libc::id_t,
    flags: libc::c_int,
) -> io::Result<Option<libc::pid_t>> {
    loop {
        let mut information = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let result = unsafe {
            libc::waitid(
                kind,
                id,
                &mut information,
                libc::WEXITED | libc::WNOHANG | flags,
            )
        };
        if result == 0 {
            let pid = unsafe { information.si_pid() };
            return Ok((pid != 0).then_some(pid));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ECHILD) => return Ok(None),
            Some(libc::EINTR) => {}
            _ => return Err(error),
        }
    }
}

/// Open the kernel's record of the cgroup a process is in, or was in when it
/// exited.
pub(super) fn membership(pid: libc::pid_t) -> io::Result<File> {
    File::open(format!("/proc/{pid}/cgroup"))
}

/// Whether `membership` names the leaf called `name` whose directory is at
/// `directory`. Both paths must agree up to the mount point. A removed leaf is
/// marked "(deleted)" and never matches.
pub(super) fn names_leaf(membership: &[u8], directory: &[u8], name: &[u8]) -> bool {
    membership
        .split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"0::"))
        .is_some_and(|path| {
            path.strip_suffix(name)
                .is_some_and(|parent| parent.ends_with(b"/"))
                && directory.ends_with(path)
        })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "Kernel fixture assertions fail the test on invalid setup."
)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const ISOLATED: &str = "PLURX_TEST_ORPHAN_ADOPTER";

    /// Run `body` in a process of its own that adopts orphans, as init does.
    /// The setting is process-wide, so the shared test process must not have it.
    #[allow(clippy::disallowed_methods)] // The re-executed test is waited for here.
    fn as_adopter(name: &str, body: impl FnOnce()) {
        if std::env::var_os(ISOLATED).is_some() {
            assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }, 0);
            return body();
        }
        let test = format!("process::containment::orphans::tests::{name}");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env(ISOLATED, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A child with an owner that has not collected it yet.
    #[allow(clippy::disallowed_methods)] // Each test waits for the child it owns.
    fn owned_zombie(code: i32) -> Child {
        let child = Command::new("/bin/sh")
            .args(["-c", &format!("exit {code}")])
            .spawn()
            .unwrap();
        exits(child.id() as libc::pid_t);
        child
    }

    #[allow(clippy::disallowed_methods)] // The test waits for it.
    fn running_child() -> Child {
        Command::new("/bin/sleep").arg("60").spawn().unwrap()
    }

    /// A killed process whose parent ended before it, so that it is ours.
    #[allow(clippy::disallowed_methods)] // The shell is waited for by `output`.
    fn orphan_zombie() -> libc::pid_t {
        let output = Command::new("/bin/sh")
            .args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"])
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        let pid = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        exits(pid);
        pid
    }

    fn exits(pid: libc::pid_t) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !waits(pid) {
            assert!(Instant::now() < deadline, "{pid} did not become a zombie");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn waits(pid: libc::pid_t) -> bool {
        exited_child(libc::P_PID, pid as libc::id_t, libc::WNOWAIT).unwrap() == Some(pid)
    }

    #[test]
    fn an_orphan_behind_an_owned_zombie_is_collected_and_the_owner_keeps_its_status() {
        as_adopter(
            "an_orphan_behind_an_owned_zombie_is_collected_and_the_owner_keeps_its_status",
            || {
                let mut owned = owned_zombie(7);
                let orphans = [orphan_zombie(), orphan_zombie()];
                assert_eq!(
                    exited_child(libc::P_ALL, 0, libc::WNOWAIT).unwrap(),
                    Some(owned.id() as libc::pid_t),
                    "the owned zombie must be the one a look at any child finds"
                );
                assert_eq!(collect(|pid| Ok(orphans.contains(&pid))).unwrap(), 2);
                assert!(orphans.iter().all(|pid| !waits(*pid)));
                assert_eq!(owned.wait().unwrap().code(), Some(7));
                assert_eq!(collect(|_| Ok(true)).unwrap(), 0);
            },
        );
    }

    #[test]
    fn only_an_exited_child_is_collected_even_if_every_process_is_a_member() {
        as_adopter(
            "only_an_exited_child_is_collected_even_if_every_process_is_a_member",
            || {
                let mut running = running_child();
                let orphan = orphan_zombie();
                let asked = std::cell::RefCell::new(Vec::new());
                let every = |pid: libc::pid_t| {
                    asked.borrow_mut().push(pid);
                    Ok(true)
                };
                assert_eq!(collect(every).unwrap(), 1);
                assert_eq!(asked.into_inner(), [orphan]);
                running.kill().unwrap();
                assert!(!running.wait().unwrap().success());
            },
        );
    }

    #[test]
    fn a_process_collected_while_its_membership_is_read_is_left_alone() {
        as_adopter(
            "a_process_collected_while_its_membership_is_read_is_left_alone",
            || {
                let orphan = orphan_zombie();
                let taken = |pid: libc::pid_t| {
                    exited_child(libc::P_PID, pid as libc::id_t, 0).map(|pid| pid.is_some())
                };
                assert_eq!(collect(taken).unwrap(), 0);
                assert!(!waits(orphan));

                orphan_zombie();
                let vanished = |_| Err(io::Error::from_raw_os_error(libc::ESRCH));
                assert_eq!(collect(vanished).unwrap(), 0);
            },
        );
    }

    #[test]
    fn a_subreaper_that_is_not_init_collects_nothing() {
        as_adopter("a_subreaper_that_is_not_init_collects_nothing", || {
            let orphan = orphan_zombie();
            assert_ne!(std::process::id(), 1);
            assert_eq!(collect_as_init(|_| Ok(true)).unwrap(), 0);
            assert!(waits(orphan));
        });
    }

    #[test]
    fn a_zombie_still_names_the_cgroup_it_exited_in() {
        as_adopter("a_zombie_still_names_the_cgroup_it_exited_in", || {
            let read = |pid| std::io::read_to_string(membership(pid).unwrap()).unwrap();
            let unified = |text: String| {
                text.lines()
                    .find(|line| line.starts_with("0::"))
                    .map(str::to_owned)
            };
            // Only a unified hierarchy keeps a zombie's membership.
            if let Some(own) = unified(read(std::process::id() as libc::pid_t)) {
                assert_eq!(unified(read(orphan_zombie())), Some(own));
            }
        });
    }

    #[test]
    fn only_the_exact_live_leaf_is_named() {
        let directory = b"/sys/fs/cgroup/a/native/plurx-1".as_slice();
        for (membership, named) in [
            ("0::/a/native/plurx-1\n", true),
            ("4:memory:/x\n0::/a/native/plurx-1\n", true),
            ("0::/plurx-1\n", false),
            ("0::/b/native/plurx-1\n", false),
            ("0::/a/native/plurx-12\n", false),
            ("0::/a/native/other-plurx-1\n", false),
            ("0::/a/native/plurx-1/below\n", false),
            ("0::/a/native/plurx-1 (deleted)\n", false),
            ("0::/a/native\n", false),
            ("0::/\n", false),
            ("4:memory:/a/native/plurx-1\n", false),
            ("", false),
        ] {
            assert_eq!(
                names_leaf(membership.as_bytes(), directory, b"plurx-1"),
                named,
                "{membership:?}"
            );
        }
    }
}

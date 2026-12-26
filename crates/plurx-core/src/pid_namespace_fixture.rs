//! A real container for restart tests: a child that is PID 1 of its own PID
//! namespace and has its own mount namespace and `/proc`.
//!
//! The proofs under test compare kernel facts (the namespace token, the PID, the
//! start time and the mount ids), so a fixture that made those facts up would
//! test itself. A host that forbids namespaces fails the test with the reason.
//! It never skips.
use std::fs::File;
use std::io::{Error, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};

pub(crate) struct Container {
    supervisor: Child,
    init: libc::pid_t,
    ended: bool,
    // The kernel reuses the token of a freed PID namespace. While this is open,
    // the next container gets a different one, as after an ordinary restart.
    _namespace: File,
}

fn check(result: libc::c_int) -> std::io::Result<()> {
    if result < 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Only errno crosses the exec boundary, so name the failed step on stderr.
fn step(what: &'static str, result: std::io::Result<()>) -> std::io::Result<()> {
    if result.is_err() {
        // SAFETY: a static buffer and its length; write is async-signal-safe.
        unsafe { libc::write(2, what.as_ptr().cast(), what.len()) };
    }
    result
}

fn write_proc(path: &std::ffi::CStr, value: &[u8]) -> std::io::Result<()> {
    // SAFETY: a NUL-terminated path and a live buffer; open, write and close
    // are async-signal-safe.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        check(fd)?;
        let written = libc::write(fd, value.as_ptr().cast(), value.len());
        let result = if written == value.len() as isize {
            Ok(())
        } else {
            Err(Error::last_os_error())
        };
        libc::close(fd);
        result
    }
}

fn pipe() -> (OwnedFd, OwnedFd) {
    let mut ends = [-1; 2];
    // SAFETY: two writable descriptors, owned below.
    assert_eq!(
        unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) },
        0
    );
    // SAFETY: pipe2 returned two new descriptors.
    unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) }
}

/// The parent of the container's init. It lives in the test's PID namespace,
/// reports the init's PID there and forwards how the init ended.
///
/// # Safety
/// Only in the forked child, before exec.
unsafe fn supervise(init: libc::pid_t, report: RawFd, release: RawFd) -> ! {
    let bytes = init.to_ne_bytes();
    libc::write(report, bytes.as_ptr().cast(), bytes.len());
    // Drop every other descriptor: the pipe that tells the spawner that exec
    // succeeded is one of them. Descriptor 3 stays for the release.
    libc::dup2(release, 3);
    libc::syscall(libc::SYS_close_range, 4_u32, u32::MAX, 0_u32);
    let mut status = 0;
    while libc::waitpid(init, &mut status, 0) < 0 {
        if *libc::__errno_location() != libc::EINTR {
            libc::_exit(125);
        }
    }
    // Stay until the test holds the namespace (see `Container::_namespace`).
    let mut byte = 0_u8;
    libc::read(3, std::ptr::from_mut(&mut byte).cast(), 1);
    if libc::WIFEXITED(status) {
        libc::_exit(libc::WEXITSTATUS(status));
    }
    libc::_exit(128 + libc::WTERMSIG(status));
}

/// Start `command` as PID 1 of a new container.
pub(crate) fn spawn(command: &mut Command) -> Container {
    spawn_as(command, (0, 0), false)
}

/// The same, with the caller's user in the container instead of root. Native
/// containment refuses to run as root. With `may_unshare`, the daemon keeps the
/// right to create namespaces, which this user loses otherwise.
#[cfg(all(feature = "fixtures", target_arch = "x86_64"))]
pub(crate) fn spawn_unprivileged(command: &mut Command, may_unshare: bool) -> Container {
    // SAFETY: getters without arguments.
    let user = unsafe { (libc::geteuid(), libc::getegid()) };
    assert_ne!(
        user.0, 0,
        "native containment has to be tested as a non-root user"
    );
    spawn_as(command, user, may_unshare)
}

/// Keep `CAP_SYS_ADMIN`, and nothing else, across the exec of another user than
/// root.
///
/// # Safety
/// Only in a forked child that is about to exec.
unsafe fn keep_admin_right() -> std::io::Result<()> {
    const VERSION_3: u32 = 0x2008_0522;
    const SYS_ADMIN: u32 = 21;
    let header = [VERSION_3, 0];
    // Effective, permitted and inheritable, for the low and the high word.
    let bit = 1_u32 << SYS_ADMIN;
    let sets = [bit, bit, bit, 0, 0, 0];
    let set = libc::syscall(libc::SYS_capset, header.as_ptr(), sets.as_ptr());
    check(if set < 0 { -1 } else { 0 })?;
    check(libc::prctl(
        libc::PR_CAP_AMBIENT,
        libc::PR_CAP_AMBIENT_RAISE,
        SYS_ADMIN as libc::c_ulong,
        0,
        0,
    ))
}

fn spawn_as(
    command: &mut Command,
    inside: (libc::uid_t, libc::gid_t),
    may_unshare: bool,
) -> Container {
    let (read_report, write_report) = pipe();
    let (read_release, write_release) = pipe();
    let (report, release) = (write_report.as_raw_fd(), read_release.as_raw_fd());
    // SAFETY: getters without arguments.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let uid_map = format!("{} {uid} 1\n", inside.0).into_bytes();
    let gid_map = format!("{} {gid} 1\n", inside.1).into_bytes();
    // SAFETY: the closure runs in the forked child before exec. It makes only
    // async-signal-safe calls and allocates nothing.
    unsafe {
        command.pre_exec(move || {
            let namespaces = libc::CLONE_NEWPID | libc::CLONE_NEWNS;
            if libc::unshare(namespaces) != 0 {
                step(
                    "namespace fixture: cannot create a user, PID and mount namespace\n",
                    check(libc::unshare(libc::CLONE_NEWUSER | namespaces)),
                )?;
                step(
                    "namespace fixture: cannot map the user\n",
                    write_proc(c"/proc/self/setgroups", b"deny")
                        .and_then(|()| write_proc(c"/proc/self/uid_map", &uid_map))
                        .and_then(|()| write_proc(c"/proc/self/gid_map", &gid_map)),
                )?;
            }
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            let init = libc::fork();
            step("namespace fixture: cannot fork the init\n", check(init))?;
            if init != 0 {
                supervise(init, report, release);
            }
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            step(
                "namespace fixture: cannot make mounts private\n",
                check(libc::mount(
                    c"none".as_ptr(),
                    c"/".as_ptr(),
                    std::ptr::null(),
                    libc::MS_REC | libc::MS_PRIVATE,
                    std::ptr::null(),
                )),
            )?;
            step(
                "namespace fixture: cannot mount /proc for the new PID namespace\n",
                check(libc::mount(
                    c"proc".as_ptr(),
                    c"/proc".as_ptr(),
                    c"proc".as_ptr(),
                    libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
                    std::ptr::null(),
                )),
            )?;
            if may_unshare {
                step(
                    "namespace fixture: cannot keep CAP_SYS_ADMIN\n",
                    keep_admin_right(),
                )?;
            }
            Ok(())
        });
    }
    let supervisor = command.spawn().unwrap_or_else(|error| {
        panic!(
            "this test needs a real PID and mount namespace, and this host refused one ({error}; \
             the failed step is on stderr). Run it as root, or allow unprivileged user namespaces \
             and an unmasked /proc."
        )
    });
    drop((write_report, read_release));
    let mut init = [0_u8; 4];
    File::from(read_report)
        .read_exact(&mut init)
        .expect("the init's PID");
    let namespace = File::open(format!("/proc/{}/ns/pid_for_children", supervisor.id()))
        .expect("the container's PID namespace");
    drop(write_release);
    Container {
        supervisor,
        init: libc::pid_t::from_ne_bytes(init),
        ended: false,
        _namespace: namespace,
    }
}

impl Container {
    /// SIGKILL the init from outside once it has written `ready`, like an
    /// out-of-memory kill or `docker kill`. When this returns, the kernel has
    /// ended the whole namespace.
    pub(crate) fn kill_when(&mut self, ready: &std::path::Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while !ready.exists() {
            if let Some(status) = self.supervisor.try_wait().expect("container status") {
                self.ended = true;
                panic!("the container ended before it was ready: {status}");
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the container never became ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // SAFETY: the supervisor has not been reaped, and it reaps the init
        // only before it exits itself, so this PID is still the init's.
        assert_eq!(unsafe { libc::kill(self.init, libc::SIGKILL) }, 0);
        assert_eq!(self.wait().code(), Some(128 + libc::SIGKILL));
    }

    /// The init's exit code, or 128 plus the signal that ended it.
    pub(crate) fn wait(&mut self) -> ExitStatus {
        self.ended = true;
        self.supervisor.wait().expect("the container's supervisor")
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        if !self.ended {
            // The init dies with its supervisor (PR_SET_PDEATHSIG).
            let _ = self.supervisor.kill();
            let _ = self.supervisor.wait();
        }
    }
}

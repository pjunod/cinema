//! Kernel-denied process creation for an uncontained process root.
//!
//! An uncontained root has no PID namespace whose emptiness proves that its
//! descendants are gone, and a successful wait of the root alone does not
//! establish descendant extinction. This hook makes the root unable to have
//! descendants at all: immediately before `exec` it sets `no_new_privs` and
//! installs a seccomp-BPF filter that refuses `fork`, `vfork` and any `clone`
//! without `CLONE_THREAD` with `EPERM`, and `clone3` with `ENOSYS` (classic
//! BPF cannot read clone3's flag structure; libc then falls back to the
//! constrained legacy `clone`, as the contained launcher's filter does).
//! Threads remain allowed: a thread is part of the root's thread group, and a
//! group leader's wait completes only after every thread has exited. Every
//! other syscall is allowed. The filter survives `execve` and is inherited by
//! nothing, because nothing can be created.
//!
//! The program is built before the fork; the hook itself only calls `prctl`
//! twice on that prepared, fixed-size array (async-signal-safe, no
//! allocation). A refused installation fails the spawn through the ordinary
//! launch-failure path. A kernel or architecture without seccomp filter
//! support never registers the hook, and the caller records that the root was
//! launched without the guarantee.

use std::io;

const LOAD_WORD: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
const JUMP_EQ: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
const JUMP_SET: u16 = 0x45; // BPF_JMP | BPF_JSET | BPF_K
const RETURN: u16 = 0x06; // BPF_RET | BPF_K
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_MODE_FILTER: libc::c_ulong = 2;
const SECCOMP_GET_ACTION_AVAIL: libc::c_ulong = 2;
const DENY: u32 = SECCOMP_RET_ERRNO | libc::EPERM as u32;
const FALL_BACK: u32 = SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
// struct seccomp_data: nr at 0, arch at 4, args[0] low half at 16 on these
// little-endian targets.
const OFFSET_NR: u32 = 0;
const OFFSET_ARCH: u32 = 4;
const OFFSET_ARG0_LOW: u32 = 16;
// Legacy clone takes its flags in the low 32 bits of the first argument on
// both targets; the kernel ignores the high half. Both targets are
// little-endian (big-endian aarch64 has another audit arch and puts that low
// word at offset 20), so any other target builds no filter and keeps full R.
const CLONE_THREAD: u32 = 0x0001_0000;

#[cfg(target_arch = "x86_64")]
mod arch {
    pub(super) const AUDIT_ARCH: u32 = 0xc000_003e; // AUDIT_ARCH_X86_64
    pub(super) const X32_SYSCALL_BIT: Option<u32> = Some(0x4000_0000);
    pub(super) const CLONE: u32 = 56;
    pub(super) const CLONE3: u32 = 435;
    pub(super) const FORK_LIKE: &[u32] = &[57, 58]; // fork, vfork
}
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arch {
    pub(super) const AUDIT_ARCH: u32 = 0xc000_00b7; // AUDIT_ARCH_AARCH64
    pub(super) const X32_SYSCALL_BIT: Option<u32> = None;
    pub(super) const CLONE: u32 = 220;
    pub(super) const CLONE3: u32 = 435;
    pub(super) const FORK_LIKE: &[u32] = &[]; // generic syscall table: clone only
}

const CAPACITY: usize = 16;

/// The prepared no-new-process program. Plain data: it moves into the hook.
#[derive(Clone, Copy)]
pub(crate) struct NoForkFilter {
    program: [libc::sock_filter; CAPACITY],
    len: u16,
}

impl NoForkFilter {
    /// The program for this architecture, when this kernel supports seccomp
    /// filters that return an errno. `None` means the root cannot be
    /// launched with the guarantee here.
    pub(crate) fn prepare() -> Option<Self> {
        let filter = Self::build()?;
        let action = SECCOMP_RET_ERRNO;
        // SAFETY: a read-only query of a stack value; SECCOMP_GET_ACTION_AVAIL
        // runs under the daemon's own filters, which the child inherits.
        let available = unsafe {
            libc::syscall(
                libc::SYS_seccomp,
                SECCOMP_GET_ACTION_AVAIL,
                0 as libc::c_ulong,
                &action as *const u32,
            )
        } == 0;
        available.then_some(filter)
    }

    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    ))]
    fn build() -> Option<Self> {
        let mut filter = Self {
            program: [libc::sock_filter {
                code: 0,
                jt: 0,
                jf: 0,
                k: 0,
            }; CAPACITY],
            len: 0,
        };
        let mut push = |code: u16, jt: u8, jf: u8, k: u32| {
            filter.program[usize::from(filter.len)] = libc::sock_filter { code, jt, jf, k };
            filter.len += 1;
        };
        // A foreign syscall ABI (i386 on x86_64, or a 32-bit image the root
        // might exec) has other numbers: refuse every syscall it makes.
        push(LOAD_WORD, 0, 0, OFFSET_ARCH);
        push(JUMP_EQ, 1, 0, arch::AUDIT_ARCH);
        push(RETURN, 0, 0, DENY);
        push(LOAD_WORD, 0, 0, OFFSET_NR);
        if let Some(bit) = arch::X32_SYSCALL_BIT {
            // x32 shares AUDIT_ARCH_X86_64 and its own clone/fork numbers.
            push(JUMP_SET, 0, 1, bit);
            push(RETURN, 0, 0, DENY);
        }
        push(JUMP_EQ, 0, 1, arch::CLONE3);
        push(RETURN, 0, 0, FALL_BACK);
        // Each fork-like number jumps to the final DENY. Remaining after this
        // instruction: the other fork-like checks, then clone, load, test,
        // ALLOW — four instructions before DENY.
        let fork_like = arch::FORK_LIKE.len();
        for (index, number) in arch::FORK_LIKE.iter().enumerate() {
            let skip = u8::try_from(fork_like - index - 1 + 4).ok()?;
            push(JUMP_EQ, skip, 0, *number);
        }
        push(JUMP_EQ, 0, 2, arch::CLONE); // not clone: ALLOW
        push(LOAD_WORD, 0, 0, OFFSET_ARG0_LOW);
        push(JUMP_SET, 0, 1, CLONE_THREAD); // a thread: ALLOW, else DENY
        push(RETURN, 0, 0, SECCOMP_RET_ALLOW);
        push(RETURN, 0, 0, DENY);
        Some(filter)
    }

    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )))]
    fn build() -> Option<Self> {
        None
    }

    #[cfg(test)]
    fn instructions(&self) -> &[libc::sock_filter] {
        &self.program[..usize::from(self.len)]
    }

    /// The pre-exec installation: two `prctl` calls on prepared data.
    ///
    /// # Safety
    /// Called only in the forked child before `exec`.
    unsafe fn install(&self) -> io::Result<()> {
        let program = libc::sock_fprog {
            len: self.len,
            filter: self.program.as_ptr().cast_mut(),
        };
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::prctl(
                libc::PR_SET_SECCOMP,
                SECCOMP_MODE_FILTER,
                &program as *const libc::sock_fprog,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Register the no-new-process filter as `command`'s next `pre_exec` hook
/// and place the root in its own process group. Returns whether the filter
/// was registered: only then may the root's later absence stand for the
/// absence of its whole process tree.
///
/// Register this after every caller hook that might create a process. The
/// one hook registered after it, the launcher's priority hook
/// (`priority::apply_policy`, added by `spawn_job_custodied`), makes only
/// `prctl(PR_SET_PDEATHSIG)`, `getppid`, `_exit` (`install_parent_death`),
/// `getpriority`, `setpriority`, `ioprio_set`, `open`, `write` and `close`
/// (`LinuxChildPriority::apply`): no `fork`, `vfork` or `clone`, and all
/// allowed by the filter.
pub(crate) fn deny_process_creation(command: &mut tokio::process::Command) -> bool {
    let Some(filter) = NoForkFilter::prepare() else {
        // No filter, no claim: the root launches exactly as before.
        return false;
    };
    // The root leads its own group, so an empty group after its wait is a
    // second, independent observation that nothing it started remains.
    command.process_group(0);
    // SAFETY: the hook only calls prctl on the prepared fixed-size program
    // moved into it: no allocation, lock or logging after fork.
    unsafe {
        command.pre_exec(move || filter.install());
    }
    true
}

/// Whether no process remains in `group`: `kill(-group, 0)` reports ESRCH.
/// Any other answer, including EPERM for a group the daemon cannot signal,
/// is not absence.
pub(crate) fn process_group_absent(group: u32) -> bool {
    let Ok(group) = libc::pid_t::try_from(group) else {
        return false;
    };
    if group <= 1 {
        return false;
    }
    // SAFETY: signal 0 delivers nothing; it only checks for existence.
    let refused = unsafe { libc::kill(-group, 0) } == -1;
    refused && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(all(
    test,
    any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )
))]
mod tests {
    use super::*;

    /// Interpret the emitted classic-BPF program, independently of its builder.
    fn evaluate(filter: &NoForkFilter, arch: u32, number: u32, arg0: u64) -> u32 {
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&number.to_ne_bytes());
        data[4..8].copy_from_slice(&arch.to_ne_bytes());
        data[16..24].copy_from_slice(&arg0.to_ne_bytes());
        let program = filter.instructions();
        let mut accumulator = 0u32;
        let mut pc = 0usize;
        for _ in 0..CAPACITY {
            let op = program[pc];
            pc += 1;
            match op.code {
                LOAD_WORD => {
                    let at = op.k as usize;
                    accumulator = u32::from_ne_bytes(data[at..at + 4].try_into().expect("word"));
                }
                JUMP_EQ => pc += usize::from(if accumulator == op.k { op.jt } else { op.jf }),
                JUMP_SET => {
                    pc += usize::from(if accumulator & op.k != 0 {
                        op.jt
                    } else {
                        op.jf
                    })
                }
                RETURN => return op.k,
                other => panic!("unexpected BPF instruction {other:#x}"),
            }
            assert!(pc < program.len(), "BPF branch left the program");
        }
        panic!("BPF program did not terminate");
    }

    #[test]
    fn the_program_denies_every_process_creation_and_allows_threads() {
        let filter = NoForkFilter::build().expect("supported architecture");
        let native = arch::AUDIT_ARCH;
        let thread = (libc::CLONE_VM
            | libc::CLONE_FS
            | libc::CLONE_FILES
            | libc::CLONE_SIGHAND
            | libc::CLONE_THREAD
            | libc::CLONE_SYSVSEM
            | libc::CLONE_SETTLS
            | libc::CLONE_PARENT_SETTID
            | libc::CLONE_CHILD_CLEARTID) as u64;
        assert_eq!(
            evaluate(&filter, native, arch::CLONE, thread),
            SECCOMP_RET_ALLOW
        );
        // A thread flag in the ignored high half is not a thread.
        assert_eq!(
            evaluate(
                &filter,
                native,
                arch::CLONE,
                (thread & !(CLONE_THREAD as u64)) | (1 << 48)
            ),
            DENY
        );
        // glibc fork(): clone(SIGCHLD | CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID).
        let fork = (libc::SIGCHLD | libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID) as u64;
        assert_eq!(evaluate(&filter, native, arch::CLONE, fork), DENY);
        assert_eq!(evaluate(&filter, native, arch::CLONE, 0), DENY);
        let vfork = (libc::CLONE_VM | libc::CLONE_VFORK | libc::SIGCHLD) as u64;
        assert_eq!(evaluate(&filter, native, arch::CLONE, vfork), DENY);
        for number in arch::FORK_LIKE {
            assert_eq!(evaluate(&filter, native, *number, 0), DENY);
        }
        assert_eq!(evaluate(&filter, native, arch::CLONE3, thread), FALL_BACK);
        for number in [
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_execve,
            libc::SYS_futex,
            libc::SYS_exit_group,
        ] {
            assert_eq!(
                evaluate(&filter, native, number as u32, 0),
                SECCOMP_RET_ALLOW
            );
        }
        // Another ABI is refused outright.
        assert_eq!(evaluate(&filter, 0x4000_0003, 2, 0), DENY); // AUDIT_ARCH_I386 fork
        assert_eq!(evaluate(&filter, 0x4000_0028, 120, 0), DENY); // AUDIT_ARCH_ARM clone
        if let Some(bit) = arch::X32_SYSCALL_BIT {
            assert_eq!(evaluate(&filter, native, bit | arch::CLONE, 0), DENY);
            assert_eq!(
                evaluate(&filter, native, bit | libc::SYS_read as u32, 0),
                DENY
            );
        }
    }

    #[test]
    fn the_numbers_match_this_target() {
        assert_eq!(i64::from(arch::CLONE), i64::from(libc::SYS_clone));
        assert_eq!(i64::from(arch::CLONE3), i64::from(libc::SYS_clone3));
        #[cfg(target_arch = "x86_64")]
        assert_eq!(
            arch::FORK_LIKE,
            &[libc::SYS_fork as u32, libc::SYS_vfork as u32]
        );
    }

    /// The kernel enforces it: a shell under the hook cannot start the child
    /// a command substitution needs, while the same shell without it can.
    #[tokio::test]
    async fn a_root_under_the_filter_cannot_fork() {
        // A command substitution always forks, in every /bin/sh; the output
        // names the child only if the child ran.
        let script = "echo ran; x=$(/bin/echo forked); echo \"child:$x\"";
        let mut free = tokio::process::Command::new("/bin/sh");
        free.args(["-c", script]);
        let output = free.output().await.expect("unfiltered shell");
        assert_eq!(output.stdout, b"ran\nchild:forked\n");

        let mut denied = tokio::process::Command::new("/bin/sh");
        denied.args(["-c", script]);
        assert!(
            deny_process_creation(&mut denied),
            "every supported Linux kernel offers seccomp errno filters"
        );
        let output = denied.output().await.expect("filtered shell starts");
        // The shell itself ran (its first echo is a builtin, before any
        // fork), so the filter denied the fork, not everything.
        assert!(
            String::from_utf8_lossy(&output.stdout).starts_with("ran\n"),
            "the filtered shell did not run: {:?} {:?}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("forked"),
            "a child escaped the filter: {:?} {:?}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn a_live_group_is_not_absent_and_an_empty_one_is() {
        let mut command = tokio::process::Command::new("/bin/sleep");
        command.arg("30").kill_on_drop(true);
        assert!(deny_process_creation(&mut command));
        let mut child = command.spawn().expect("filtered sleep");
        let group = child.id().expect("live pid");
        assert!(
            !process_group_absent(group),
            "the live leader is in its group"
        );
        child.start_kill().expect("kill the leader");
        child.wait().await.expect("reap the leader");
        assert!(process_group_absent(group), "nothing remains in the group");
        assert!(!process_group_absent(0) && !process_group_absent(1));
    }
}

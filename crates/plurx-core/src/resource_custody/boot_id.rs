//! Whether this start can tell a reboot from a container's own boot id.
//!
//! systemd-nspawn mounts a file of its own over the kernel's boot id, with a
//! new value for each container. Two daemons on one running kernel can then
//! record different boots, and what the first one started may still run.

/// The file that every daemon records its boot from, inside a proc filesystem.
#[cfg(any(target_os = "linux", test))]
const FILE: &str = "/sys/kernel/random/boot_id";

/// Whether mount `id` of a `mountinfo` shows the kernel's own file at
/// `/proc/sys/kernel/random/boot_id`. A container runtime may mount a part of
/// proc over itself, usually `/proc/sys` read-only. That is still the kernel's.
#[cfg(any(target_os = "linux", test))]
fn shown_by_the_kernel(mountinfo: &str, id: u64) -> bool {
    mountinfo.lines().any(|line| {
        let Some((mount, filesystem)) = line.split_once(" - ") else {
            return false;
        };
        let mount: Vec<_> = mount.split(' ').collect();
        let [number, _, _, root, point, ..] = mount.as_slice() else {
            return false;
        };
        let path = format!("/proc{FILE}");
        number.parse() == Ok(id)
            && filesystem.split(' ').next() == Some("proc")
            && path.strip_prefix(point).is_some_and(|rest| {
                format!("{}{rest}", root.strip_suffix('/').unwrap_or(root)) == FILE
            })
    })
}

/// The mount that this process reads its boot id through, and its `mountinfo`.
#[cfg(target_os = "linux")]
fn mount_of_the_file() -> Option<(u64, String)> {
    use std::os::fd::AsRawFd;
    #[cfg(test)]
    if let Some(mount) = super::container_exit::tests::process::mount_of_the_boot_id() {
        return Some(mount);
    }
    let file = std::fs::File::open(format!("/proc{FILE}")).ok()?;
    let id = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())?;
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    Some((id, mountinfo))
}

/// Whether the boot id that this process reads is the running kernel's.
#[cfg(target_os = "linux")]
pub(super) fn is_the_kernels() -> bool {
    mount_of_the_file().is_some_and(|(id, mountinfo)| shown_by_the_kernel(&mountinfo, id))
}

/// The inode of this process's time namespace.
#[cfg(target_os = "linux")]
fn time_namespace() -> std::io::Result<u64> {
    #[cfg(test)]
    if let Some(inode) = super::container_exit::tests::process::time_namespace() {
        return Ok(inode);
    }
    std::fs::metadata("/proc/self/ns/time").map(|time| std::os::unix::fs::MetadataExt::ino(&time))
}

/// Whether the clocks of the time namespace are the kernel's own.
#[cfg(any(target_os = "linux", test))]
fn has_the_kernels_clocks(time_namespace: std::io::Result<u64>) -> bool {
    /// `PROC_TIME_INIT_INO`, a fixed number of the kernel's interface.
    const INITIAL: u64 = 0xEFFF_FFFA;
    match time_namespace {
        Ok(inode) => inode == INITIAL,
        // A kernel without time namespaces.
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// When the running kernel started, in nanoseconds of the wall clock. A time
/// namespace could move it, so only the initial one is accepted.
#[cfg(target_os = "linux")]
pub(super) fn kernel_started() -> Option<i128> {
    if !has_the_kernels_clocks(time_namespace()) {
        return None;
    }
    let read = |clock| {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::zeroed();
        // SAFETY: a valid clock and a writable buffer.
        let read = unsafe { libc::clock_gettime(clock, time.as_mut_ptr()) } == 0;
        // SAFETY: successful clock_gettime initialized it.
        read.then(|| unsafe { time.assume_init() })
            .map(|time| i128::from(time.tv_sec) * 1_000_000_000 + i128::from(time.tv_nsec))
    };
    // In this order a pause between the two gives an earlier start, which
    // accepts less.
    let now = read(libc::CLOCK_REALTIME)?;
    Some(now - read(libc::CLOCK_BOOTTIME)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "\
24 30 0:22 / /proc rw,nosuid,nodev,noexec,relatime shared:12 - proc proc rw
30 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
";

    #[test]
    fn the_kernels_boot_id_is_recognised_through_a_containers_read_only_proc() {
        assert!(shown_by_the_kernel(HOST, 24));
        let container = "\
612 611 0:55 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
420 612 0:55 /sys /proc/sys ro,nosuid,nodev,noexec,relatime - proc proc rw
";
        assert!(shown_by_the_kernel(container, 420));
    }

    #[test]
    fn a_boot_id_that_something_else_shows_is_not_the_kernels() {
        // As systemd-nspawn does it: a file of its own, over the kernel's.
        let nspawn = format!(
            "{HOST}\
91 24 0:49 /proc-sys-kernel-random-boot-id /proc/sys/kernel/random/boot_id ro,nosuid,nodev,noexec - tmpfs tmpfs rw
92 24 0:22 /sys/kernel/random/uuid /proc/sys/kernel/random/boot_id ro - proc proc rw
94 24 0:49 /sys/kernel/random/boot_id /proc/sys/kernel/random/boot_id ro - tmpfs tmpfs rw
93 24 0:51 / /proc/sys/kernel/random/boot_id rw - fuse.lxcfs lxcfs rw
"
        );
        for (id, why) in [
            (91, "a file of the container manager"),
            (92, "another file of proc"),
            (94, "a file at the same path elsewhere"),
            (93, "a filesystem of its own"),
            (30, "a mount elsewhere"),
            (99, "no such mount"),
        ] {
            assert!(!shown_by_the_kernel(&nspawn, id), "{why}");
        }
        assert!(!shown_by_the_kernel("", 24));
        assert!(!shown_by_the_kernel("24 30 0:22", 24));
    }

    #[test]
    fn only_the_initial_time_namespace_has_the_kernels_clocks() {
        use std::io::{Error, ErrorKind};
        assert!(has_the_kernels_clocks(Ok(4_026_531_834)));
        assert!(has_the_kernels_clocks(Err(Error::from(
            ErrorKind::NotFound
        ))));
        assert!(!has_the_kernels_clocks(Ok(4_026_532_800)));
        assert!(!has_the_kernels_clocks(Err(Error::from(
            ErrorKind::PermissionDenied
        ))));
    }
}

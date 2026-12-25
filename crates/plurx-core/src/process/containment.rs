//! Owned native descendant containment. Kernel limits and task extinction are
//! separate facts; neither is evidence that a whole playback graph is bounded.

use std::io;

/// Finite kernel limits configured before any child enters a domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeDomainLimits {
    memory_bytes: u64,
    tasks: u32,
}

impl NativeDomainLimits {
    pub fn new(memory_bytes: u64, tasks: u32) -> io::Result<Self> {
        // The platform factory also validates the actual kernel page size.
        if memory_bytes == 0 || tasks == 0 || memory_bytes > i64::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "finite positive native limits required",
            ));
        }
        Ok(Self {
            memory_bytes,
            tasks,
        })
    }

    pub fn memory_bytes(self) -> u64 {
        self.memory_bytes
    }
    pub fn tasks(self) -> u32 {
        self.tasks
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod orphans;
#[cfg(target_os = "linux")]
pub use linux::{
    NativeDomainCreateFailure, NativeDomainExtinction, NativeDomainIdentity, NativeDomainRoot,
    NativeFactoryCleanupSummary, OwnedNativeDomain,
};

/// Whether a process's `/proc/PID/cgroup` names the leaf whose directory is at
/// `directory`, on a cgroup2 mount rooted at `/` whose mount point is the first
/// `mount_point` bytes of that path. The kernel names a cgroup by its path below
/// the mount, so nothing but the whole rest of `directory` will do. It marks a
/// removed cgroup " (deleted)", which matches no live leaf.
#[cfg(any(target_os = "linux", test))]
fn names_leaf(membership: &[u8], directory: &[u8], mount_point: usize) -> bool {
    let named = membership
        .split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"0::"));
    named.is_some() && named == directory.get(mount_point..)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "Fixture assertions fail the test on invalid setup."
)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_live_leaf_is_named() {
        let mount = "/sys/fs/cgroup";
        let directory = format!("{mount}/a/native/plurx-1");
        let names = |membership: &str, mount_point| {
            names_leaf(membership.as_bytes(), directory.as_bytes(), mount_point)
        };
        for (membership, named) in [
            ("0::/a/native/plurx-1\n", true),
            ("4:memory:/x\n0::/a/native/plurx-1\n", true),
            ("0::/plurx-1\n", false),
            ("0::/native/plurx-1\n", false),
            ("0::/cgroup/a/native/plurx-1\n", false),
            ("0::/b/native/plurx-1\n", false),
            ("0::/a/native/plurx-12\n", false),
            ("0::/a/native/other-plurx-1\n", false),
            ("0::/a/native/plurx-1/below\n", false),
            ("0::/a/native/plurx-1 (deleted)\n", false),
            ("0::/a/native\n", false),
            ("0::/\n", false),
            ("0::\n", false),
            ("4:memory:/a/native/plurx-1\n", false),
            ("", false),
        ] {
            assert_eq!(names(membership, mount.len()), named, "{membership:?}");
        }
        assert!(!names("0::/a/native/plurx-1\n", "/sys/fs".len()));
        assert!(!names("0::/a/native/plurx-1\n", directory.len() + 1));
        assert!(!names("", directory.len() + 1));
    }

    #[test]
    fn native_limits_refuse_zero_and_nonfinite_values() {
        assert!(NativeDomainLimits::new(0, 1).is_err());
        assert!(NativeDomainLimits::new(4096, 0).is_err());
        assert!(NativeDomainLimits::new(u64::MAX, 1).is_err());
        assert_eq!(NativeDomainLimits::new(65536, 2).unwrap().tasks(), 2);
    }
}

//! Effective constraints are dimensions, not a mixed "spare" score. A limit
//! that cannot be read stays unknown. A limit that is not set is the
//! machine's: with no cgroup ceiling the kernel's ceiling is physical RAM,
//! as it is the host's CPUs and task count. Memory is the lowest of every
//! `memory.max` and `memory.high` on the process's cgroup path and
//! `MemTotal`; swap is not counted. A stricter limit above a private cgroup
//! namespace's root cannot be seen from inside it and is not applied.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::process::observation::{Metric, UnknownReason};

pub mod admission;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EffectiveLimits {
    /// The standard library's affinity/container-aware scheduling width, not
    /// measured CPU use or a promise that every thread can be busy at once.
    pub available_threads: Metric<u64>,
    /// Aggregate CPU nanoseconds that may be consumed per wall second.
    pub cpu_ns_per_second: Metric<u64>,
    /// Effective memory ceiling: the lowest cgroup `memory.max`/`memory.high`
    /// on this process's path, or physical RAM when none is set (and never
    /// above it). Not current free memory; swap is not counted.
    pub memory_ceiling_bytes: Metric<u64>,
    pub open_file_ceiling: Metric<u64>,
    pub age_ms: u64,
}

// Retain the same native context until every admission-vector dimension has
// been sampled. It is only an observation owner, never an admission ticket.
struct SampledLimits {
    at: Instant,
    value: EffectiveLimits,
    #[cfg(target_os = "linux")]
    view: Option<LinuxView>,
}

struct CachedLimits {
    at: Instant,
    value: EffectiveLimits,
    #[cfg(target_os = "linux")]
    view: Option<CgroupCacheKey>,
}

static CACHE: LazyLock<Mutex<Option<CachedLimits>>> = LazyLock::new(Mutex::default);

/// Controller values are sampled at most once per second for the same native
/// view and calling-thread width. A cache hit still verifies the actual current
/// root, leaf and leader/thread membership; another worker cannot reuse a wider
/// or differently contained caller's observation. No Store access or mutation.
pub fn snapshot() -> EffectiveLimits {
    snapshot_with_sample(CACHE_REUSABLE_FOR).value
}

/// The longest a cached controller sample serves a plain [`snapshot`].
const CACHE_REUSABLE_FOR: Duration = Duration::from_secs(1);

fn available_threads() -> Metric<u64> {
    std::thread::available_parallelism()
        .ok()
        .and_then(|value| u64::try_from(value.get()).ok())
        .map(Metric::Known)
        .unwrap_or(Metric::Unknown(UnknownReason::Inaccessible))
}

// Keep the precise original sample time across cache hits. Admission must use
// the oldest sampled component, not the time a poll revalidated its identity.
// `max_age` bounds how old a reused sample may be. Admission passes a window
// well inside its ledger's own freshness limit, so a sample it has just taken
// is never already at the edge of expiry when its reservation is checked.
fn snapshot_with_sample(max_age: Duration) -> SampledLimits {
    let sampled_at = Instant::now();
    let threads = available_threads();
    #[cfg(target_os = "linux")]
    let view = LinuxView::capture(threads);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    if let Some(cached) = cache.as_ref() {
        let age = now.saturating_duration_since(cached.at);
        #[cfg(target_os = "linux")]
        let same_view = view.as_ref().is_some_and(|current| {
            cached.view.as_ref() == Some(&current.key) && current.matches_current()
        });
        #[cfg(not(target_os = "linux"))]
        let same_view = cached.value.available_threads == threads;
        if age < max_age && same_view {
            let mut value = cached.value;
            value.age_ms = u64::try_from(age.as_millis()).unwrap_or(u64::MAX);
            return SampledLimits {
                at: cached.at,
                value,
                #[cfg(target_os = "linux")]
                view,
            };
        }
    }
    #[cfg(target_os = "linux")]
    let (cpu, memory) = containment(threads, view.as_ref());
    #[cfg(not(target_os = "linux"))]
    let (cpu, memory) = containment(threads);
    let value = EffectiveLimits {
        available_threads: threads,
        cpu_ns_per_second: cpu,
        memory_ceiling_bytes: memory,
        open_file_ceiling: file_limit(),
        age_ms: 0,
    };
    *cache = Some(CachedLimits {
        at: sampled_at,
        value,
        #[cfg(target_os = "linux")]
        view: view.as_ref().map(|current| current.key.clone()),
    });
    SampledLimits {
        at: sampled_at,
        value,
        #[cfg(target_os = "linux")]
        view,
    }
}

#[cfg(unix)]
fn file_limit() -> Metric<u64> {
    // SAFETY: getrlimit writes one initialized rlimit of the documented size.
    let mut limits: libc::rlimit = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } != 0 {
        return Metric::Unknown(UnknownReason::Inaccessible);
    }
    if limits.rlim_cur == libc::RLIM_INFINITY {
        return unlimited_file_ceiling();
    }
    Metric::Known(limits.rlim_cur)
}

/// An unlimited NOFILE soft limit is bounded by the kernel's per-process
/// maximum, `fs.nr_open`, which no process can exceed. Linux refuses a NOFILE
/// limit above `nr_open`, so this is a defensive reading, not a common path.
#[cfg(target_os = "linux")]
fn unlimited_file_ceiling() -> Metric<u64> {
    std::fs::read_to_string("/proc/sys/fs/nr_open")
        .ok()
        .and_then(|value| parse_nr_open(&value))
        .map(Metric::Known)
        .unwrap_or(Metric::Unknown(UnknownReason::Inaccessible))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn unlimited_file_ceiling() -> Metric<u64> {
    Metric::Unknown(UnknownReason::Unbounded)
}

#[cfg(any(target_os = "linux", test))]
fn parse_nr_open(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok().filter(|limit| *limit > 0)
}

/// This node's memory in bytes: the published memory ceiling on Linux (see
/// [`EffectiveLimits::memory_ceiling_bytes`]), `hw.memsize` on macOS, and
/// `None` anywhere else or whenever a read fails. This and
/// [`snapshot`] are the one place plurx reads its memory. The admission
/// ledger's measured capacity is Linux-only: on macOS this sizes the copy
/// budget and subtitle installs, while [`snapshot`] reports Unsupported.
pub fn node_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        match snapshot().memory_ceiling_bytes {
            Metric::Known(bytes) => Some(bytes),
            Metric::Unknown(_) => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        // SAFETY: hw.memsize is a u64; the buffer and its size describe one.
        let status = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&mut bytes as *mut u64).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0 && size == std::mem::size_of::<u64>() && bytes > 0).then_some(bytes)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Physical RAM from `/proc/meminfo`.
#[cfg(target_os = "linux")]
fn host_memory_total() -> Option<u64> {
    meminfo_total_bytes(&read_bounded(std::path::Path::new("/proc/meminfo"))?)
}

/// `MemTotal` from `/proc/meminfo`, which reports kibibytes.
#[cfg(any(target_os = "linux", test))]
fn meminfo_total_bytes(meminfo: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix("MemTotal:")?;
        let kib = rest.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()?;
        kib.checked_mul(1024).filter(|bytes| *bytes > 0)
    })
}

/// The memory ceiling from physical RAM and the lowest cgroup limit, if any.
/// Unreadable RAM is unknown even under a cgroup limit: the limit alone
/// cannot say whether the machine has that much.
#[cfg(any(target_os = "linux", test))]
fn memory_ceiling(host: Option<u64>, cgroup: Option<u64>) -> Metric<u64> {
    match host {
        Some(host) => Metric::Known(cgroup.map_or(host, |limit| limit.min(host))),
        None => Metric::Unknown(UnknownReason::Inaccessible),
    }
}

#[cfg(not(unix))]
fn file_limit() -> Metric<u64> {
    Metric::Unknown(UnknownReason::Unsupported)
}

#[cfg(target_os = "linux")]
fn containment(threads: Metric<u64>, view: Option<&LinuxView>) -> (Metric<u64>, Metric<u64>) {
    let unknown = Metric::Unknown(UnknownReason::Inaccessible);
    let Some(view) = view.filter(|view| view.matches_current()) else {
        return (unknown, unknown);
    };
    // Each dimension fails on its own: an unreadable CPU interface does not
    // erase a readable memory ceiling, nor the reverse.
    let threads = match threads {
        Metric::Known(value) => Some(value),
        Metric::Unknown(_) => None,
    };
    let read = |path: &std::path::Path| view.native.read_controller(path);
    let (cpu, memory) = match view.native.boundary {
        RootBoundary::True => hierarchy_limits(&view.root, &view.leaf, threads.unwrap_or(0), read),
        RootBoundary::Visible => visible_hierarchy_limits(
            &view.root,
            &view.leaf,
            threads.unwrap_or(0),
            &calling_thread_cpus().unwrap_or_default(),
            read,
        ),
    };
    if !view.matches_current() {
        return (unknown, unknown);
    }
    (
        cpu.filter(|_| threads.is_some())
            .map(Metric::Known)
            .unwrap_or(unknown),
        memory
            .map(|limit| memory_ceiling(host_memory_total(), limit))
            .unwrap_or(unknown),
    )
}

// Cache identity is observed only from retained native descriptors and the
// coherent current leader/thread proc view. No caller-supplied proof bit or
// pathname-only parser can create a reusable positive capacity certificate.
#[cfg(target_os = "linux")]
#[derive(Clone, PartialEq, Eq)]
struct CgroupCacheKey {
    cgroups: String,
    mounts: String,
    root_device: u64,
    root_inode: u64,
    leaf_device: u64,
    leaf_inode: u64,
    available_threads: Metric<u64>,
}

#[cfg(target_os = "linux")]
struct LinuxView {
    root: std::path::PathBuf,
    leaf: std::path::PathBuf,
    native: UnifiedRoot,
    key: CgroupCacheKey,
}

#[cfg(target_os = "linux")]
impl LinuxView {
    fn capture(available_threads: Metric<u64>) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        let (cgroups, mounts) = current_cgroup_view()?;
        let (root, leaf) = unified_path(&cgroups, &mounts)?;
        // Mountinfo's '/' is namespace-relative. Only an actual root-only
        // kernel interface establishes the complete hierarchy boundary;
        // without it the view is bounded by what this process can see.
        let native = verified_cgroup_root(&root, &leaf)?;
        if !native.matches_view(&root, &leaf, &cgroups, &mounts) {
            return None;
        }
        let root_metadata = native.directory.metadata().ok()?;
        let leaf_metadata = native.leaf.metadata().ok()?;
        let key = CgroupCacheKey {
            cgroups,
            mounts,
            root_device: root_metadata.dev(),
            root_inode: root_metadata.ino(),
            leaf_device: leaf_metadata.dev(),
            leaf_inode: leaf_metadata.ino(),
            available_threads,
        };
        Some(Self {
            root,
            leaf,
            native,
            key,
        })
    }

    fn matches_current(&self) -> bool {
        self.key.available_threads == available_threads()
            && self
                .native
                .matches_view(&self.root, &self.leaf, &self.key.cgroups, &self.key.mounts)
    }
}

#[cfg(not(target_os = "linux"))]
fn containment(_threads: Metric<u64>) -> (Metric<u64>, Metric<u64>) {
    // No adapter observes Windows job objects or macOS containment yet, so
    // CPU and memory are unsupported here, not inferred. Once one reads them,
    // an absent limit is the machine's total, as on Linux.
    (
        Metric::Unknown(UnknownReason::Unsupported),
        Metric::Unknown(UnknownReason::Unsupported),
    )
}

/// Retained native identity of the TRUE cgroup2 hierarchy root. This is a
/// short-lived observation owner, never a reservation or native-close witness.
#[cfg(target_os = "linux")]
struct UnifiedRoot {
    directory: std::fs::File,
    _root_only_interface: Option<std::fs::File>,
    leaf: std::fs::File,
    boundary: RootBoundary,
}

/// Whether the retained root is the kernel's true root or only the root this
/// process can see.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RootBoundary {
    True,
    Visible,
}

#[cfg(target_os = "linux")]
impl UnifiedRoot {
    fn read_controller(&self, path: &std::path::Path) -> Option<String> {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        // Every ancestor sample must come from this same kernel hierarchy,
        // not an ordinary file or an overmounted controller pathname.
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path.parent()?)
            .ok()?;
        let metadata = directory.metadata().ok()?;
        if !metadata.is_dir() || metadata.dev() != self.directory.metadata().ok()?.dev() {
            return None;
        }
        let name: &[u8] = match path.file_name()?.to_str()? {
            "cpu.max" => b"cpu.max\0",
            "memory.max" => b"memory.max\0",
            "memory.high" => b"memory.high\0",
            "cgroup.controllers" => b"cgroup.controllers\0",
            "cgroup.type" => b"cgroup.type\0",
            "cpuset.cpus.effective" => b"cpuset.cpus.effective\0",
            "pids.max" => b"pids.max\0",
            "pids.current" => b"pids.current\0",
            _ => return None,
        };
        read_interface_at(&directory, name)
    }

    fn matches_view(
        &self,
        root: &std::path::Path,
        leaf: &std::path::Path,
        cgroups: &str,
        mounts: &str,
    ) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let (Ok(actual), Ok(named), Ok(actual_leaf), Ok(named_leaf)) = (
            self.directory.metadata(),
            std::fs::symlink_metadata(root),
            self.leaf.metadata(),
            std::fs::symlink_metadata(leaf),
        ) else {
            return false;
        };
        if !named.is_dir()
            || !named_leaf.is_dir()
            || actual.dev() != named.dev()
            || actual.ino() != named.ino()
            || actual_leaf.dev() != named_leaf.dev()
            || actual_leaf.ino() != named_leaf.ino()
            || actual_leaf.dev() != actual.dev()
        {
            return false;
        }
        if actual_leaf.ino() != actual.ino()
            && read_interface_at(&self.leaf, b"cgroup.type\0")
                .is_none_or(|value| value.trim() != "domain")
        {
            return false;
        } // Unsupported threaded groups remain Unknown.
          // Verify BOTH actual leader and calling-thread membership. The sample
          // runs in Tokio/blocking workers; a narrower worker must not inherit a
          // leader-only capacity certificate. A private namespace/global-bind
          // mismatch also fails this positive kernel membership test.
        let Some(processes) = read_interface_at(&self.leaf, b"cgroup.procs\0") else {
            return false;
        };
        let Some(threads) = read_interface_at(&self.leaf, b"cgroup.threads\0") else {
            return false;
        };
        // SAFETY: gettid returns the current calling thread's kernel TID.
        let Ok(tid) = u32::try_from(unsafe { libc::syscall(libc::SYS_gettid) }) else {
            return false;
        };
        member_present(&processes, std::process::id())
            && member_present(&threads, tid)
            && current_cgroup_view().is_some_and(|(now_cgroups, now_mounts)| {
                now_cgroups == cgroups && now_mounts == mounts
            })
    }
}

#[cfg(target_os = "linux")]
fn current_cgroup_view() -> Option<(String, String)> {
    let cgroups = read_bounded(std::path::Path::new("/proc/self/cgroup"))?;
    let mounts = read_bounded(std::path::Path::new("/proc/self/mountinfo"))?;
    if read_bounded(std::path::Path::new("/proc/thread-self/cgroup"))? != cgroups
        || read_bounded(std::path::Path::new("/proc/thread-self/mountinfo"))? != mounts
    {
        return None;
    }
    Some((cgroups, mounts))
}

#[cfg(target_os = "linux")]
fn read_interface_at(directory: &std::fs::File, name: &[u8]) -> Option<String> {
    use std::io::Read as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::fs::MetadataExt as _;
    let name = std::ffi::CStr::from_bytes_with_nul(name).ok()?;
    // SAFETY: a validated NUL-terminated component is opened relative to the
    // same retained directory. Symlinks and pathname fallbacks are refused.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: successful openat returned a new uniquely owned descriptor.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.dev() != directory.metadata().ok()?.dev() {
        return None;
    }
    let mut value = String::new();
    file.take(64 * 1024 + 1).read_to_string(&mut value).ok()?;
    (value.len() <= 64 * 1024).then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn member_present(document: &str, id: u32) -> bool {
    let mut found = false;
    for line in document.lines() {
        let value = line.trim();
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        let Ok(member) = value.parse::<u32>() else {
            return false;
        };
        found |= member == id;
    }
    found
}

/// The cgroup2 root this process can see. Where the kernel's root-only
/// marker is absent the mount's '/' is a visible root: a cgroup namespace's
/// own root, or the true root of a kernel without isolated partitions.
#[cfg(target_os = "linux")]
fn verified_cgroup_root(root: &std::path::Path, leaf: &std::path::Path) -> Option<UnifiedRoot> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)
        .ok()?;
    let metadata = directory.metadata().ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the actual owned directory stays live; fstatfs initializes stats.
    if unsafe { libc::fstatfs(directory.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    if stats.f_type != libc::CGROUP2_SUPER_MAGIC {
        return None;
    }
    if !metadata.is_dir() {
        return None;
    }
    // Kernel cgroup-v2 ABI: cpuset.cpus.isolated is "a read-only and root
    // cgroup only" file (Documentation/admin-guide/cgroup-v2.rst, Cpuset
    // Interface Files). A non-init cgroup namespace may call its subtree '/',
    // but cannot create this root-only kernfs interface, so its presence
    // proves the true root. Its absence (a namespace root, or a kernel that
    // predates isolated partitions) leaves a visible root, whose limits come
    // from the files this process can read; any other open failure stays
    // Unknown.
    // SAFETY: a static NUL-terminated component is opened relative to the SAME
    // owned cgroup2 directory; no pathname fallback or symlink adoption exists.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c"cpuset.cpus.isolated".as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    let (marker, boundary) = if fd < 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOENT) {
            return None;
        }
        (None, RootBoundary::Visible)
    } else {
        // SAFETY: openat returned a new, uniquely owned descriptor.
        let marker = unsafe { std::fs::File::from_raw_fd(fd) };
        let marker_metadata = marker.metadata().ok()?;
        if !marker_metadata.is_file() || metadata.dev() != marker_metadata.dev() {
            return None;
        }
        (Some(marker), RootBoundary::True)
    };
    let leaf = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(leaf)
        .ok()?;
    let leaf_metadata = leaf.metadata().ok()?;
    if !leaf_metadata.is_dir() || leaf_metadata.dev() != metadata.dev() {
        return None;
    }
    Some(UnifiedRoot {
        directory,
        _root_only_interface: marker,
        leaf,
        boundary,
    })
}

/// Fold what a process under a visible root can see: its own cgroup's
/// granted CPUs within its affinity, then every visible level's quota.
///
/// CPUs in an isolated partition are not in any other cgroup's
/// cpuset.cpus.effective ("other cgroups outside of that partition cannot use
/// any CPUs in that set", cgroup-v2.rst, cpuset.cpus.partition), so counting
/// the leaf's effective CPUs that the calling thread may run on cannot count
/// an isolated CPU. A visible root that is itself a non-root cgroup (it has
/// cgroup.type, "exists on non-root cgroups") carries its own cpu.max and
/// memory.max for each controller it lists; a true root has neither file.
/// Any file the fold needs and cannot read leaves the view Unknown.
#[cfg(any(target_os = "linux", test))]
fn visible_hierarchy_limits(
    root: &std::path::Path,
    leaf: &std::path::Path,
    threads: u64,
    affinity: &[usize],
    mut read: impl FnMut(&std::path::Path) -> Option<String>,
) -> Folded {
    let Some(leaf_controllers) = read(&leaf.join("cgroup.controllers")) else {
        return (None, None);
    };
    let width = if leaf_controllers
        .split_whitespace()
        .any(|name| name == "cpuset")
    {
        read(&leaf.join("cpuset.cpus.effective"))
            .and_then(|value| parse_cpu_list(&value))
            .map(|effective| {
                affinity
                    .iter()
                    .filter(|cpu| effective.contains(cpu))
                    .count()
            })
    } else {
        // Without the cpuset controller here, the kernel still confines the
        // thread's affinity to the CPUs its cpuset grants.
        Some(affinity.len())
    };
    let width = width
        .and_then(|width| u64::try_from(width).ok())
        .filter(|width| *width > 0);
    let (cpu, memory) =
        hierarchy_limits(root, leaf, width.map_or(0, |w| threads.min(w)), &mut read);
    let mut cpu = cpu.filter(|_| width.is_some());
    let mut memory = memory;
    if read(&root.join("cgroup.type")).is_some() {
        let Some(controllers) = read(&root.join("cgroup.controllers")) else {
            return (None, None);
        };
        fold_level(&controllers, root, &mut cpu, &mut memory, &mut read);
    }
    (cpu, memory)
}

/// The kernel's cpu list format: comma-separated CPUs and inclusive ranges.
#[cfg(any(target_os = "linux", test))]
fn parse_cpu_list(value: &str) -> Option<Vec<usize>> {
    const MAX_CPUS: usize = 1 << 16;
    let mut cpus = Vec::new();
    for part in value.trim().split(',').filter(|part| !part.is_empty()) {
        let (first, last) = match part.split_once('-') {
            Some((first, last)) => (first.parse::<usize>().ok()?, last.parse::<usize>().ok()?),
            None => {
                let cpu = part.parse::<usize>().ok()?;
                (cpu, cpu)
            }
        };
        if first > last || last >= MAX_CPUS {
            return None;
        }
        cpus.extend(first..=last);
    }
    cpus.sort_unstable();
    cpus.dedup();
    Some(cpus)
}

/// The CPUs the calling thread may run on.
#[cfg(target_os = "linux")]
fn calling_thread_cpus() -> Option<Vec<usize>> {
    // SAFETY: sched_getaffinity initializes this caller-owned set for pid
    // zero, which denotes the calling thread.
    let mut set = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
    if unsafe { libc::sched_getaffinity(0, std::mem::size_of_val(&set), &mut set) } != 0 {
        return None;
    }
    Some(
        (0..libc::CPU_SETSIZE as usize)
            // SAFETY: each index is below CPU_SETSIZE, and set is initialized.
            .filter(|cpu| unsafe { libc::CPU_ISSET(*cpu, &set) })
            .collect(),
    )
}

/// Per-dimension fold result. `None` is unreadable; memory's inner `None`
/// is "no limit on this path" (the machine's RAM bounds it).
#[cfg(any(target_os = "linux", test))]
type Folded = (Option<u64>, Option<Option<u64>>);

/// Fold one cgroup level's own limits into the running ceilings. A
/// controller's interface files exist only where it is enabled for this
/// level, and a level without it sets no limit of its own, so only listed
/// controllers are read. A listed controller whose file cannot be read
/// leaves that dimension, and only that one, unknown.
#[cfg(any(target_os = "linux", test))]
fn fold_level(
    controllers: &str,
    level: &std::path::Path,
    cpu: &mut Option<u64>,
    memory: &mut Option<Option<u64>>,
    read: &mut impl FnMut(&std::path::Path) -> Option<String>,
) {
    let listed = |name: &str| controllers.split_whitespace().any(|entry| entry == name);
    if listed("cpu") {
        *cpu = cpu.and_then(|cpu| {
            Some(match parse_cpu_max(&read(&level.join("cpu.max"))?)? {
                Some(quota) => cpu.min(quota),
                None => cpu,
            })
        });
    }
    if listed("memory") {
        for file in MEMORY_LIMIT_FILES {
            *memory = memory.and_then(|memory| {
                Some(match parse_memory_max(&read(&level.join(file))?)? {
                    Some(limit) => Some(memory.map_or(limit, |old: u64| old.min(limit))),
                    None => memory,
                })
            });
        }
    }
}

/// Fold controller data only. The caller must first retain a verified true
/// root and must revalidate its native identity and current membership after
/// this fold. Unit data fixtures cannot publish capacity or fabricate that proof.
#[cfg(any(target_os = "linux", test))]
fn hierarchy_limits(
    root: &std::path::Path,
    leaf: &std::path::Path,
    threads: u64,
    mut read: impl FnMut(&std::path::Path) -> Option<String>,
) -> Folded {
    if leaf.strip_prefix(root).is_err() {
        return (None, None);
    }
    let mut cpu = threads.checked_mul(1_000_000_000);
    let mut memory = Some(None);
    let mut current = leaf;
    let mut ancestors = 1_u8; // Includes the independently verified root.
    while current != root {
        ancestors = ancestors.saturating_add(1);
        if ancestors > 64 {
            return (None, None);
        }
        // Every NON-ROOT ancestor is read; leaf 'max' cannot hide a stricter
        // parent. The true root has no controller max interfaces.
        let Some(controllers) = read(&current.join("cgroup.controllers")) else {
            return (None, None);
        };
        fold_level(&controllers, current, &mut cpu, &mut memory, &mut read);
        let Some(parent) = current.parent() else {
            return (None, None);
        };
        current = parent;
    }
    (cpu, memory)
}

#[cfg(target_os = "linux")]
fn read_bounded(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut value = String::new();
    file.take(64 * 1024 + 1).read_to_string(&mut value).ok()?;
    (value.len() <= 64 * 1024).then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn parse_cpu_max(value: &str) -> Option<Option<u64>> {
    let mut words = value.split_whitespace();
    let quota = words.next()?;
    let period = words.next()?.parse::<u64>().ok()?;
    if words.next().is_some() || period == 0 {
        return None;
    }
    if quota == "max" {
        return Some(None);
    }
    let quota = quota.parse::<u64>().ok()?;
    let budget = u128::from(quota) * 1_000_000_000 / u128::from(period);
    Some(Some(u64::try_from(budget).ok()?))
}

/// The cgroup v2 memory ceilings. `memory.high` counts: past it the kernel
/// throttles and reclaims the group hard, so work sized above it does not
/// run as planned. `memory.low`/`memory.min` are protections, not ceilings.
#[cfg(any(target_os = "linux", test))]
const MEMORY_LIMIT_FILES: [&str; 2] = ["memory.max", "memory.high"];

#[cfg(any(target_os = "linux", test))]
fn parse_memory_max(value: &str) -> Option<Option<u64>> {
    if value.trim() == "max" {
        Some(None)
    } else {
        value.trim().parse().ok().map(Some)
    }
}

#[cfg(any(target_os = "linux", test))]
fn unified_path(cgroups: &str, mounts: &str) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    use std::path::{Component, Path};
    let group = cgroups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let group = Path::new(group);
    // Text alone cannot distinguish a true-root member from a namespace's
    // synthetic '/'. Production callers additionally verify the actual root.
    if !group.is_absolute()
        || group
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    // Mountinfo escapes are intentionally not guessed. An unusual escaped
    // mount/root remains Unknown rather than reading a different hierarchy.
    for line in mounts.lines() {
        let (before, after) = line.split_once(" - ")?;
        if after.split_whitespace().next()? != "cgroup2" {
            continue;
        }
        let fields: Vec<_> = before.split_whitespace().take(6).collect();
        let root = *fields.get(3)?;
        let mount = *fields.get(4)?;
        if root.contains('\\') || mount.contains('\\') {
            continue;
        }
        let root = Path::new(root);
        let mount = Path::new(mount);
        if !root.is_absolute() || !mount.is_absolute() {
            continue;
        }
        // A subtree mount hides possibly stricter parents. Do not call the
        // visible leaf's allowance the effective containment ceiling.
        if root != Path::new("/") {
            continue;
        }
        let Ok(relative) = group.strip_prefix(root) else {
            continue;
        };
        let leaf = mount.join(relative);
        // Reject aliases of this member's actual ancestry/interfaces. An
        // unrelated sibling (for example a legacy net_cls mount) cannot hide
        // this unified member's constraints.
        if !hierarchy_mount_is_unshadowed(mount, &leaf, mounts)? {
            continue;
        }
        return Some((mount.to_owned(), leaf));
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn hierarchy_mount_is_unshadowed(
    root: &std::path::Path,
    leaf: &std::path::Path,
    mounts: &str,
) -> Option<bool> {
    use std::path::{Component, Path};
    leaf.strip_prefix(root).ok()?;
    for line in mounts.lines() {
        let (before, _) = line.split_once(" - ")?;
        let mount_text = before.split_whitespace().nth(4)?;
        let mount = Path::new(mount_text);
        if !mount.is_absolute()
            || mount
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return None;
        }
        if mount == root || !mount.starts_with(root) {
            continue;
        }
        // proc mountinfo octal-escapes spaces, tabs, newlines and backslashes.
        // An undecoded path could hide a relevant bind from comparisons with
        // the actual member path. Keep this unusual hierarchy Unknown.
        if mount_text.contains('\\') {
            return None;
        }
        if leaf.starts_with(mount) {
            return Some(false);
        }
        let parent = mount.parent()?;
        let name = mount.file_name()?.to_str()?;
        let root_marker = parent == root && name == "cpuset.cpus.isolated";
        let membership = parent == leaf
            && (matches!(name, "cgroup.procs" | "cgroup.threads")
                || (leaf != root && name == "cgroup.type"));
        // A visible root's own interfaces are read too, so the root's files
        // count as well as every ancestor's.
        let controller = parent.starts_with(root)
            && leaf.starts_with(parent)
            && matches!(
                name,
                "cpu.max"
                    | "memory.max"
                    | "pids.max"
                    | "pids.current"
                    | "cgroup.controllers"
                    | "cgroup.type"
                    | "cpuset.cpus.effective"
            );
        if root_marker || membership || controller {
            return Some(false);
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", feature = "fixtures"))]
    static CACHE_FIXTURE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn nested_cgroup_directory_and_controller_binds_do_not_certify_complete_hierarchy() {
        let root = "41 25 0:32 / /sys/fs/cgroup ro - cgroup2 cgroup ro";
        for mount in [
            "/sys/fs/cgroup/team",
            "/sys/fs/cgroup/team/job",
            "/sys/fs/cgroup/team/cpu.max",
            "/sys/fs/cgroup/team/job/pids.current",
            "/sys/fs/cgroup/team/job/cgroup.procs",
            "/sys/fs/cgroup/team/job/cgroup.threads",
            "/sys/fs/cgroup/team/job/cgroup.type",
            "/sys/fs/cgroup/cpuset.cpus.isolated",
        ] {
            let views = format!("{root}\n42 41 0:32 /other {mount} ro - cgroup2 cgroup ro");
            assert!(unified_path("0::/team/job", &views).is_none());
        }
        let sibling = format!("{root}\n42 25 0:42 / /sys/fs/cgroup-backup ro - tmpfs tmpfs ro");
        assert!(unified_path("0::/team/job", &sibling).is_some());
    }

    #[test]
    fn unrelated_legacy_controller_mount_does_not_hide_unified_member_limits() {
        let mounts = "41 25 0:32 / /sys/fs/cgroup ro - cgroup2 cgroup2 rw\n42 41 0:77 / /sys/fs/cgroup/net_cls ro - cgroup net_cls rw,net_cls";
        let (root, leaf) = unified_path("0::/system.slice/job\n", mounts)
            .expect("unrelated legacy controller does not shadow this member");
        assert_eq!(root, std::path::Path::new("/sys/fs/cgroup"));
        assert_eq!(leaf, root.join("system.slice/job"));
        // Parsing paths supplies no native root or membership authority.
    }

    #[test]
    fn escaped_mountpoints_cannot_hide_member_ancestry_or_controller_binds() {
        let root = "41 25 0:32 / /sys/fs/cgroup ro - cgroup2 cgroup2 rw";
        for mount in [
            r"/sys/fs/cgroup/team\040name",
            r"/sys/fs/cgroup/team\040name/cpu.max",
            r"/sys/fs/cgroup/team\040name/job/cgroup.procs",
            r"/sys/fs/cgroup/team\134name/cpu.max",
        ] {
            let mounts = format!("{root}\n42 41 0:32 /other {mount} ro - cgroup2 cgroup2 ro");
            assert!(unified_path("0::/team name/job\n", &mounts).is_none());
        }
    }

    #[test]
    fn fractional_quota_is_not_rounded_up_to_an_idle_core() {
        assert_eq!(parse_cpu_max("50000 100000\n"), Some(Some(500_000_000)));
        assert_eq!(parse_cpu_max("max 100000"), Some(None));
        assert_eq!(parse_cpu_max("max 0"), None);
        assert_eq!(parse_cpu_max("1 0"), None);
        assert_eq!(parse_cpu_max("1 1 extra"), None);
        assert_eq!(parse_memory_max("max\n"), Some(None));
        assert_eq!(parse_memory_max("0"), Some(Some(0)));
        assert_eq!(parse_memory_max("-1"), None);
    }

    #[test]
    fn cgroup_hierarchy_is_resolved_relative_to_its_actual_mount_root() {
        let mounts = "41 25 0:32 / /sys/fs/cgroup rw - cgroup2 cgroup rw";
        let (root, leaf) = unified_path("0::/tenant/app\n", mounts).expect("mount");
        assert_eq!(root, std::path::Path::new("/sys/fs/cgroup"));
        assert_eq!(leaf, std::path::Path::new("/sys/fs/cgroup/tenant/app"));
        assert!(unified_path("0::/tenant/../other", mounts).is_none());
        assert!(unified_path(
            "0::/tenant/app",
            "41 25 0:32 /tenant /sys/fs/cgroup rw - cgroup2 cgroup rw"
        )
        .is_none());
        assert!(unified_path("1:cpu:/app", mounts).is_none());
    }

    #[test]
    fn complete_controller_fold_stops_before_verified_root_and_keeps_stricter_parent() {
        use std::path::Path;
        let root = Path::new("/hierarchy");
        let values = [
            ("/hierarchy/team/job/cgroup.controllers", "cpu memory pids"),
            ("/hierarchy/team/job/cpu.max", "250000 100000"),
            ("/hierarchy/team/job/memory.max", "15032385536"),
            ("/hierarchy/team/job/memory.high", "max"),
            ("/hierarchy/team/cgroup.controllers", "cpu memory"),
            ("/hierarchy/team/cpu.max", "100000 100000"),
            ("/hierarchy/team/memory.max", "10737418240"),
            ("/hierarchy/team/memory.high", "max"),
        ];
        let result = hierarchy_limits(root, Path::new("/hierarchy/team/job"), 8, |path| {
            assert_ne!(path.parent(), Some(root), "root has no max interfaces");
            values
                .iter()
                .find(|(name, _)| path == Path::new(name))
                .map(|(_, text)| (*text).into())
        });
        assert_eq!(result, (Some(1_000_000_000), Some(Some(10_737_418_240))));
    }

    #[test]
    fn missing_nonroot_controller_stays_unknown_even_with_other_finite_limits() {
        use std::path::Path;
        // A listed controller's unreadable file leaves only its own
        // dimension unknown; unreadable controllers leave both.
        for (missing, expected) in [
            ("cpu.max", (None, Some(Some(15_032_385_536)))),
            ("memory.max", (Some(2_000_000_000), None)),
            ("memory.high", (Some(2_000_000_000), None)),
            ("cgroup.controllers", (None, None)),
        ] {
            assert_eq!(
                hierarchy_limits(Path::new("/h"), Path::new("/h/job"), 8, |path| {
                    match path.file_name()?.to_str()? {
                        name if name == missing => None,
                        "cgroup.controllers" => Some("cpu memory".into()),
                        "cpu.max" => Some("200000 100000".into()),
                        "memory.max" => Some("15032385536".into()),
                        "memory.high" => Some("max".into()),
                        _ => None,
                    }
                }),
                expected,
                "{missing}"
            );
        }
    }

    /// A level whose parent does not enable a controller has no interface
    /// files for it and sets no limit of its own; a stricter level that does
    /// enable it still binds.
    #[test]
    fn a_level_without_a_controller_sets_no_limit_of_its_own() {
        use std::path::Path;
        let values = [
            ("/h/system.slice/plurxd.service/cgroup.controllers", "pids"),
            ("/h/system.slice/cgroup.controllers", "cpu memory pids"),
            ("/h/system.slice/cpu.max", "max 100000"),
            ("/h/system.slice/memory.max", "8589934592"),
            ("/h/system.slice/memory.high", "max"),
        ];
        let result = hierarchy_limits(
            Path::new("/h"),
            Path::new("/h/system.slice/plurxd.service"),
            4,
            |path| {
                values
                    .iter()
                    .find(|(name, _)| path == Path::new(name))
                    .map(|(_, text)| (*text).into())
            },
        );
        assert_eq!(result, (Some(4_000_000_000), Some(Some(8_589_934_592))));
        let none_enabled = hierarchy_limits(Path::new("/h"), Path::new("/h/job"), 2, |path| {
            (path.file_name()? == "cgroup.controllers").then(String::new)
        });
        assert_eq!(none_enabled, (Some(2_000_000_000), Some(None)));
    }

    #[test]
    fn true_root_member_text_does_not_itself_authorize_capacity() {
        let mounts = "41 25 0:32 / /sys/fs/cgroup ro - cgroup2 cgroup ro";
        let (root, leaf) = unified_path("0::/\n", mounts).expect("text selection only");
        assert_eq!(root, leaf);
        // No verified native root is constructed by this parser/data test.
        assert_eq!(
            hierarchy_limits(&root, &leaf, 2, |_| panic!("no nonroot interface")),
            (Some(2_000_000_000), Some(None))
        );
    }

    /// No limit anywhere is the machine's RAM, as the kernel enforces it; a
    /// limit is taken only below it, and unreadable RAM stays unknown.
    #[test]
    fn an_uncapped_node_has_its_physical_memory() {
        let total = meminfo_total_bytes("MemTotal:       65536000 kB\nMemFree: 1 kB\n");
        assert_eq!(total, Some(65_536_000 * 1024));
        assert_eq!(meminfo_total_bytes("MemFree: 3 kB\n"), None);
        assert_eq!(meminfo_total_bytes("MemTotal: 0 kB\n"), None);
        // Every level says max: the ceiling is MemTotal.
        let all_max = hierarchy_limits(
            std::path::Path::new("/h"),
            std::path::Path::new("/h/system.slice/plurxd.service"),
            8,
            |path| match path.file_name()?.to_str()? {
                "cgroup.controllers" => Some("cpu memory pids".into()),
                "cpu.max" => Some("max 100000".into()),
                "memory.max" | "memory.high" => Some("max".into()),
                _ => None,
            },
        );
        assert_eq!(all_max, (Some(8_000_000_000), Some(None)));
        assert_eq!(
            memory_ceiling(total, None),
            Metric::Known(65_536_000 * 1024)
        );
        // A limit above physical RAM (a lazy container default) clamps to it.
        assert_eq!(
            memory_ceiling(Some(8 << 30), Some(64 << 30)),
            Metric::Known(8 << 30)
        );
        assert_eq!(
            memory_ceiling(Some(64 << 30), Some(20 << 30)),
            Metric::Known(20 << 30)
        );
        // RAM that cannot be read is unknown, limit or not.
        assert_eq!(
            memory_ceiling(None, None),
            Metric::Unknown(UnknownReason::Inaccessible)
        );
        assert_eq!(
            memory_ceiling(None, Some(20 << 30)),
            Metric::Unknown(UnknownReason::Inaccessible)
        );
    }

    /// memory.high is a ceiling at any level, below a looser memory.max.
    #[test]
    fn memory_high_bounds_the_ceiling() {
        use std::path::Path;
        let values = [
            ("/h/team/job/cgroup.controllers", "cpu memory"),
            ("/h/team/job/cpu.max", "max 100000"),
            ("/h/team/job/memory.max", "max"),
            ("/h/team/job/memory.high", "12884901888"),
            ("/h/team/cgroup.controllers", "cpu memory"),
            ("/h/team/cpu.max", "max 100000"),
            ("/h/team/memory.max", "17179869184"),
            ("/h/team/memory.high", "max"),
        ];
        let result = hierarchy_limits(Path::new("/h"), Path::new("/h/team/job"), 4, |path| {
            values
                .iter()
                .find(|(name, _)| path == Path::new(name))
                .map(|(_, text)| (*text).into())
        });
        assert_eq!(result, (Some(4_000_000_000), Some(Some(12_884_901_888))));

        let hierarchy = tempfile::tempdir().expect("visible hierarchy");
        let root = hierarchy.path();
        cgroup_files(
            root,
            &[
                ("", "cgroup.type", "domain\n"),
                ("", "cgroup.controllers", "cpu memory\n"),
                ("", "cpu.max", "max 100000\n"),
                ("", "memory.max", "max\n"),
                ("", "memory.high", "4294967296\n"),
            ],
        );
        assert_eq!(
            visible_hierarchy_limits(root, root, 2, &[0, 1], read_file),
            (Some(2_000_000_000), Some(Some(4_294_967_296)))
        );
    }

    /// An unlimited NOFILE soft limit is bounded by fs.nr_open.
    #[test]
    fn unlimited_open_files_fall_back_to_nr_open() {
        assert_eq!(parse_nr_open("1048576\n"), Some(1_048_576));
        assert_eq!(parse_nr_open("0"), None);
        assert_eq!(parse_nr_open("garbage"), None);
        #[cfg(target_os = "linux")]
        assert!(
            matches!(unlimited_file_ceiling(), Metric::Known(limit) if limit > 0),
            "fs.nr_open is readable on Linux"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ordinary_directory_or_missing_kernel_root_marker_is_not_cgroup_root_proof() {
        let directory = tempfile::tempdir().expect("owned capacity fixture directory");
        assert!(
            verified_cgroup_root(directory.path(), directory.path()).is_none(),
            "a pathname or absent controller files cannot manufacture any cgroup root identity"
        );
    }

    /// Write cgroup interface files under a temp hierarchy, keyed by the
    /// directory relative to its root.
    fn cgroup_files(root: &std::path::Path, files: &[(&str, &str, &str)]) {
        for (directory, name, value) in files {
            let directory = root.join(directory);
            std::fs::create_dir_all(&directory).expect("cgroup directory");
            std::fs::write(directory.join(name), value).expect("cgroup interface");
        }
    }

    fn read_file(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// Inside a private cgroup namespace the visible root is the container's
    /// own cgroup: its cpu.max, memory.max and granted CPUs bound the process.
    #[test]
    fn a_namespace_root_bounds_capacity_with_its_own_controllers() {
        let hierarchy = tempfile::tempdir().expect("visible hierarchy");
        let root = hierarchy.path();
        cgroup_files(
            root,
            &[
                ("", "cgroup.type", "domain\n"),
                ("", "cgroup.controllers", "cpuset cpu io memory pids\n"),
                ("", "cpu.max", "150000 100000\n"),
                ("", "memory.max", "2147483648\n"),
                ("", "memory.high", "max\n"),
                ("", "cpuset.cpus.effective", "0-1,3\n"),
            ],
        );
        assert_eq!(
            visible_hierarchy_limits(root, root, 4, &[0, 1, 2, 3], read_file),
            (Some(1_500_000_000), Some(Some(2_147_483_648)))
        );
    }

    /// A stricter visible ancestor still binds a nested member, and the
    /// leaf's granted CPUs bound it before any quota.
    #[test]
    fn a_nested_member_under_a_namespace_root_keeps_the_stricter_level() {
        let hierarchy = tempfile::tempdir().expect("visible hierarchy");
        let root = hierarchy.path();
        cgroup_files(
            root,
            &[
                ("", "cgroup.type", "domain\n"),
                ("", "cgroup.controllers", "cpuset cpu memory\n"),
                ("", "cpu.max", "max 100000\n"),
                ("", "memory.max", "1073741824\n"),
                ("", "memory.high", "max\n"),
                ("job", "cgroup.controllers", "cpuset cpu memory\n"),
                ("job", "cpu.max", "max 100000\n"),
                ("job", "memory.max", "max\n"),
                ("job", "memory.high", "max\n"),
                ("job", "cpuset.cpus.effective", "2-3\n"),
            ],
        );
        assert_eq!(
            visible_hierarchy_limits(root, &root.join("job"), 8, &[0, 1, 2, 3], read_file),
            (Some(2_000_000_000), Some(Some(1_073_741_824)))
        );
    }

    /// CPUs in an isolated partition are absent from every other cgroup's
    /// effective set, so a thread whose affinity still names them cannot
    /// count them.
    #[test]
    fn cpus_outside_the_granted_set_are_not_counted() {
        let hierarchy = tempfile::tempdir().expect("visible hierarchy");
        let root = hierarchy.path();
        cgroup_files(
            root,
            &[
                ("", "cgroup.type", "domain\n"),
                ("", "cgroup.controllers", "cpuset cpu\n"),
                ("", "cpu.max", "max 100000\n"),
                ("", "cpuset.cpus.effective", "0-1\n"),
            ],
        );
        assert_eq!(
            visible_hierarchy_limits(root, root, 4, &[0, 1, 2, 3], read_file),
            (Some(2_000_000_000), Some(None))
        );
        cgroup_files(root, &[("", "cpuset.cpus.effective", "\n")]);
        assert_eq!(
            visible_hierarchy_limits(root, root, 4, &[0, 1, 2, 3], read_file),
            (None, Some(None)),
            "no granted CPU is no CPU capacity; memory is unaffected"
        );
    }

    /// A kernel without isolated partitions has no root-only marker, so its
    /// true root is a visible root. It has no cgroup.type and no controller
    /// max files; the calling thread's CPUs bound it.
    #[test]
    fn a_true_root_without_isolated_partitions_is_known_from_its_cpus() {
        let hierarchy = tempfile::tempdir().expect("visible hierarchy");
        let root = hierarchy.path();
        cgroup_files(root, &[("", "cgroup.controllers", "cpu memory pids\n")]);
        assert_eq!(
            visible_hierarchy_limits(root, root, 8, &[0, 1, 2], read_file),
            (Some(3_000_000_000), Some(None))
        );
    }

    /// Every file the visible fold needs is mandatory once its controller is
    /// listed; an unreadable one leaves that dimension unknown.
    #[test]
    fn an_unreadable_visible_interface_stays_unknown() {
        let complete = [
            ("", "cgroup.type", "domain\n"),
            ("", "cgroup.controllers", "cpuset cpu memory\n"),
            ("", "cpu.max", "200000 100000\n"),
            ("", "memory.max", "max\n"),
            ("", "memory.high", "max\n"),
            ("", "cpuset.cpus.effective", "0-3\n"),
        ];
        // Each listed file is required for its own dimension only.
        let (cpu, memory) = (Some(2_000_000_000), Some(None));
        for (missing, expected) in [
            ("cgroup.controllers", (None, None)),
            ("cpu.max", (None, memory)),
            ("memory.max", (cpu, None)),
            ("memory.high", (cpu, None)),
            ("cpuset.cpus.effective", (None, memory)),
        ] {
            let hierarchy = tempfile::tempdir().expect("visible hierarchy");
            let root = hierarchy.path();
            cgroup_files(root, &complete);
            std::fs::remove_file(root.join(missing)).expect("drop interface");
            assert_eq!(
                visible_hierarchy_limits(root, root, 4, &[0, 1, 2, 3], read_file),
                expected,
                "{missing} is required for its dimension"
            );
        }
    }

    #[test]
    fn cpu_lists_follow_the_kernel_format() {
        assert_eq!(parse_cpu_list("0-2,5,7-8\n"), Some(vec![0, 1, 2, 5, 7, 8]));
        assert_eq!(parse_cpu_list("\n"), Some(vec![]));
        assert_eq!(parse_cpu_list("3-1"), None);
        assert_eq!(parse_cpu_list("a"), None);
    }

    #[test]
    fn a_bind_over_a_visible_root_interface_hides_the_hierarchy() {
        let root = "41 25 0:32 / /sys/fs/cgroup ro - cgroup2 cgroup ro";
        for mount in [
            "/sys/fs/cgroup/cpu.max",
            "/sys/fs/cgroup/memory.max",
            "/sys/fs/cgroup/cgroup.type",
            "/sys/fs/cgroup/cgroup.controllers",
            "/sys/fs/cgroup/cpuset.cpus.effective",
        ] {
            let views = format!("{root}\n42 41 0:32 /other {mount} ro - cgroup2 cgroup ro");
            assert!(unified_path("0::/\n", &views).is_none(), "{mount}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_ordinary_directory_is_not_a_visible_cgroup_root() {
        let directory = tempfile::tempdir().expect("owned capacity fixture directory");
        assert!(verified_cgroup_root(directory.path(), directory.path()).is_none());
    }

    #[test]
    fn membership_data_requires_the_actual_id_and_rejects_malformed_rows() {
        assert!(member_present("12\n34\n", 34));
        assert!(!member_present("12\n34\n", 35));
        assert!(!member_present("34\ninvalid\n", 34));
        assert!(!member_present("", 34));
    }

    /// Controlled native fixture: either a private namespace root or the
    /// actual non-root container member under a visible full hierarchy.
    /// It never creates a marker or fabricates a positive root identity.
    #[cfg(all(target_os = "linux", feature = "fixtures"))]
    #[test]
    fn actual_nonroot_cgroup_cannot_supply_kernel_root_authority() {
        let (cgroups, mounts) = current_cgroup_view().expect("actual coherent caller view");
        let (root, leaf) = unified_path(&cgroups, &mounts).expect("actual unified mount");
        assert!(
            root != leaf || std::fs::symlink_metadata(root.join("cpuset.cpus.isolated")).is_err(),
            "fixture requires an actual non-root container cgroup, not a true-root member"
        );
        assert!(
            verified_cgroup_root(&leaf, &leaf)
                .is_none_or(|native| native.boundary != RootBoundary::True),
            "a real cgroup2 subtree/private namespace root is not global-root proof"
        );
    }

    /// The production reader admits every interface the folds read: a name
    /// missing from its allow-list would silently blank a dimension.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_production_reader_reads_every_folded_interface() {
        let Some(view) = LinuxView::capture(available_threads()) else {
            return; // No verifiable cgroup2 view on this host.
        };
        let controllers = view
            .native
            .read_controller(&view.leaf.join("cgroup.controllers"))
            .expect("cgroup.controllers is always readable");
        // Pick a non-root level where the memory controller is enabled.
        let mut level = view.leaf.as_path();
        let mut listed = controllers;
        while level != view.root && !listed.split_whitespace().any(|name| name == "memory") {
            level = level.parent().expect("level below the root");
            listed = view
                .native
                .read_controller(&level.join("cgroup.controllers"))
                .unwrap_or_default();
        }
        if level == view.root {
            return; // Memory is not delegated below this root.
        }
        for file in MEMORY_LIMIT_FILES {
            assert!(
                view.native.read_controller(&level.join(file)).is_some(),
                "{file} must be readable through the production reader"
            );
        }
    }

    /// Actual controlled finite-container observation, not an injected cap.
    #[cfg(all(target_os = "linux", feature = "fixtures"))]
    #[test]
    fn actual_complete_hierarchy_reports_finite_cpu_memory_and_task_evidence() {
        let limits = snapshot();
        assert!(
            matches!(limits.cpu_ns_per_second, Metric::Known(value) if value > 0),
            "actual containment CPU remains unknown: {limits:?}"
        );
        let total = host_memory_total().expect("MemTotal is readable");
        assert!(
            matches!(limits.memory_ceiling_bytes, Metric::Known(value) if value > 0 && value <= total),
            "actual memory ceiling must be Known and at most MemTotal: {limits:?}"
        );
        let root = tempfile::tempdir().expect("owned capacity fixture directory");
        let observed = super::admission::snapshot(root.path());
        assert!(
            matches!(observed.capacity.processes, Metric::Known(value) if value > 0),
            "actual task headroom remains unknown: {observed:?}"
        );
        assert!(
            matches!(observed.capacity.kernel_tasks, Metric::Known(value) if value > 0),
            "actual kernel-task evidence remains unknown: {observed:?}"
        );
    }

    /// Controlled finite Linux runner: the child changes only its own TID's
    /// affinity, then exits. It never mutates a cgroup or the parent's affinity.
    /// Both observations use actual native view verification and controller IO.
    #[cfg(all(target_os = "linux", feature = "fixtures"))]
    #[test]
    fn actual_narrower_thread_cannot_reuse_parent_capacity_cache() {
        let _cache_fixture = CACHE_FIXTURE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fn affinity() -> libc::cpu_set_t {
            // SAFETY: sched_getaffinity initializes this caller-owned set for
            // pid zero, which denotes the calling thread.
            let mut set = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
            assert_eq!(
                unsafe { libc::sched_getaffinity(0, std::mem::size_of_val(&set), &mut set) },
                0,
                "actual calling-thread affinity must be readable"
            );
            set
        }
        fn members(set: &libc::cpu_set_t) -> Vec<usize> {
            (0..libc::CPU_SETSIZE as usize)
                // SAFETY: each index is below CPU_SETSIZE, and set is initialized.
                .filter(|cpu| unsafe { libc::CPU_ISSET(*cpu, set) })
                .collect()
        }
        let parent_affinity = members(&affinity());
        assert!(
            parent_affinity.len() >= 2,
            "controlled runner needs two actual eligible CPUs, got {parent_affinity:?}"
        );
        // Discard only an older observation. No injected cap/native authority.
        *CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let started = Instant::now();
        let parent = snapshot();
        assert!(
            matches!(parent.available_threads, Metric::Known(value) if value >= 2),
            "controlled runner needs an actual parent width >=2: {parent:?}"
        );
        assert!(
            matches!(parent.cpu_ns_per_second, Metric::Known(value) if value > 1_000_000_000),
            "controlled runner needs an actual CPU ceiling above one core: {parent:?}"
        );
        let cpu = parent_affinity[0];
        let child = std::thread::spawn(move || {
            // SAFETY: zeroed set is initialized by CPU_ZERO/CPU_SET; the chosen
            // CPU came from the actual eligible set. PID zero changes only this
            // new thread, which is joined below; no external thread is changed.
            let mut narrowed = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
            unsafe {
                libc::CPU_ZERO(&mut narrowed);
                libc::CPU_SET(cpu, &mut narrowed);
            }
            assert_eq!(
                unsafe { libc::sched_setaffinity(0, std::mem::size_of_val(&narrowed), &narrowed) },
                0,
                "narrow only the owned fixture thread"
            );
            assert_eq!(members(&affinity()), vec![cpu]);
            snapshot()
        })
        .join()
        .expect("owned narrowed thread completed");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "controlled fixture must exercise the live one-second cache window"
        );
        assert_eq!(child.available_threads, Metric::Known(1), "{child:?}");
        assert!(matches!(child.cpu_ns_per_second, Metric::Known(value) if value > 0 && value <= 1_000_000_000),
            "same native hierarchy with narrower calling-thread width: parent={parent:?}, child={child:?}");
        assert_eq!(
            members(&affinity()),
            parent_affinity,
            "joining the owned thread leaves parent affinity unchanged"
        );
    }

    #[cfg(all(target_os = "linux", feature = "fixtures"))]
    #[test]
    fn actual_admission_poll_preserves_original_controller_sample_time() {
        let _cache_fixture = CACHE_FIXTURE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let sample = snapshot_with_sample(CACHE_REUSABLE_FOR);
        let sampled_at = sample.at;
        let limits = sample.value;
        assert!(
            matches!(limits.cpu_ns_per_second, Metric::Known(value) if value > 0)
                && matches!(limits.memory_ceiling_bytes, Metric::Known(value) if value > 0),
            "controlled finite runner must provide actual controller evidence: {limits:?}"
        );
        let directory = tempfile::tempdir().expect("owned capacity fixture directory");
        for _ in 0..3 {
            let polled_at = Instant::now();
            let observed = super::admission::snapshot(directory.path());
            if polled_at.duration_since(sampled_at) < super::admission::MAX_SAMPLE_AGE {
                assert_eq!(
                    observed.measured_at, sampled_at,
                    "fresh FD/task/filesystem samples cannot renew cached controller freshness"
                );
            } else {
                assert!(
                    observed.measured_at >= polled_at,
                    "admission cannot reuse a controller sample older than its window"
                );
            }
            assert_eq!(
                observed.capacity.cpu_ns_per_second,
                limits.cpu_ns_per_second
            );
            assert_eq!(observed.capacity.memory_bytes, limits.memory_ceiling_bytes);
        }
    }
}

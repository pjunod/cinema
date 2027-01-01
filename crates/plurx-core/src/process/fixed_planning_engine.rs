//! Cold, original P-owned Linux FFmpeg engine observation. The two command
//! children and every dependency File are entered only after the P arm; this
//! module returns no Child, File, task, or descriptor number to application
//! code. Errors retain the enclosing P obligation as Unknown until recovery.
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

#[cfg(any(test, feature = "fixtures"))]
pub(crate) mod fixtures;
pub(crate) mod native;
pub(crate) mod package;
use uuid::Uuid;

use crate::adaptive_resources::runtime::finite_native::NativeFactoryRef;
use crate::process::contained_launch::FixedEngineCommand;
use crate::process::observation::{Metric, ProcessIdentity, ProcessObserver};
use crate::process::{spawn_job_custodied, ChildJob, ChildWork};
use crate::resource_custody::codec_v2::{
    FixedPlanningEngineTaskV1, FIXED_PLANNING_ENGINE_MAX_OBJECTS,
};
use crate::source_identity::SourceIdentity;

const MAX_COMMAND_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_OBJECT_BYTES: u64 = 512 * 1024 * 1024;
const HASH_BUFFER_BYTES: usize = 256 * 1024;
const ENGINE_WORK: ChildWork = ChildWork::background("fixed planning engine observation");

pub(crate) struct FixedEngineNativeProfile {
    pub original_roots: u64,
    pub file_slots: u64,
    pub inherited_child_file_slots: u64,
    pub pipe_readers: u64,
    pub hash_buffer_bytes: u64,
    pub max_command_output_bytes: u64,
    /// Bounded retained Rust custody and closed-object inventory storage.
    pub retained_custody_bytes: u64,
}
pub(crate) fn fixed_engine_native_profile() -> FixedEngineNativeProfile {
    use std::mem::{align_of, size_of};
    use std::sync::atomic::AtomicUsize;
    // PATH_MAX bounds each canonical path accepted by the native open. Seven
    // signed/unsigned 64-bit stat fields use at most 7*20+6 ASCII bytes.
    // Actual Vec/String capacities remain checked before a future refund.
    let object_version_bytes = 7 * 20 + 6;
    let file_inventory_bytes = FIXED_PLANNING_ENGINE_MAX_OBJECTS as u64
        * (size_of::<FixedEngineFileClosed>() as u64
            + size_of::<HeldPackageFile>() as u64
            + libc::PATH_MAX as u64
            + object_version_bytes
            + size_of::<(PathBuf, String)>() as u64
            + 64
            + size_of::<PathBuf>() as u64
            + libc::PATH_MAX as u64
            + size_of::<Vec<u8>>() as u64
            + 32);
    let arc_fd_bytes =
        (size_of::<OwnedFd>() + 2 * size_of::<AtomicUsize>() + 2 * align_of::<OwnedFd>()) as u64;
    let custody_bytes = file_inventory_bytes
        + size_of::<FixedEngineNativeCompletion>() as u64
        + size_of::<FixedEngineNativeFailure>() as u64
        + size_of::<EngineCommandCustody>() as u64
        + size_of::<PreparedEnginePackage>() as u64
        + 2 * arc_fd_bytes
        + 2 * libc::PATH_MAX as u64
        + 2 * size_of::<Vec<u8>>() as u64;
    FixedEngineNativeProfile {
        original_roots: 2,
        file_slots: FIXED_PLANNING_ENGINE_MAX_OBJECTS as u64,
        inherited_child_file_slots: 1,
        pipe_readers: 4,
        hash_buffer_bytes: HASH_BUFFER_BYTES as u64,
        max_command_output_bytes: MAX_COMMAND_OUTPUT_BYTES as u64,
        retained_custody_bytes: custody_bytes,
    }
}

pub(crate) struct FixedEngineRootClosed {
    identity: ProcessIdentity,
    close_operation_id: Uuid,
    exit_status: std::process::ExitStatus,
    stdout: FixedEnginePipeClosed,
    stderr: FixedEnginePipeClosed,
    session_closed: SessionClosed,
    pidfd_closed: PidfdClosed,
    // The child-local descriptor was installed from the original prearmed
    // producer File before exec. It becomes extinct with this original group.
    inherited_producer_file_owner_id: Option<Uuid>,
}
enum SessionClosed {
    KilledOriginalGroupAndObservedAbsent,
    OriginalGroupAlreadyAbsent,
    OriginalSealedDomain(crate::process::containment::NativeDomainIdentity),
}
struct PidfdClosed;
pub(crate) struct FixedEnginePipeClosed {
    owner_id: Uuid,
    close_operation_id: Uuid,
    drained_bytes: usize,
}
pub(crate) struct FixedEngineHashBufferClosed {
    owner_id: Uuid,
    close_operation_id: Uuid,
    capacity_bytes: usize,
}
impl FixedEnginePipeClosed {
    pub(crate) fn verified(&self) -> bool {
        self.drained_bytes <= MAX_COMMAND_OUTPUT_BYTES
    }
    pub(crate) fn owner_id(&self) -> Uuid {
        self.owner_id
    }
    pub(crate) fn close_operation_id(&self) -> Uuid {
        self.close_operation_id
    }
}
impl FixedEngineHashBufferClosed {
    pub(crate) fn verified(&self) -> bool {
        self.capacity_bytes <= HASH_BUFFER_BYTES
    }
    pub(crate) fn owner_id(&self) -> Uuid {
        self.owner_id
    }
    pub(crate) fn close_operation_id(&self) -> Uuid {
        self.close_operation_id
    }
}
impl FixedEngineRootClosed {
    pub(crate) fn identity(&self) -> ProcessIdentity {
        self.identity
    }
    pub(crate) fn close_operation_id(&self) -> Uuid {
        self.close_operation_id
    }
    pub(crate) fn inherited_producer_file_owner_id(&self) -> Option<Uuid> {
        self.inherited_producer_file_owner_id
    }
    pub(crate) fn verified(&self) -> bool {
        self.exit_status.success()
            && self.identity.pid != 0
            && self.identity.start_marker != 0
            && self.stdout.verified()
            && self.stderr.verified()
            && match self.session_closed {
                SessionClosed::KilledOriginalGroupAndObservedAbsent
                | SessionClosed::OriginalGroupAlreadyAbsent => true,
                SessionClosed::OriginalSealedDomain(identity) => identity.inode != 0,
            }
            && matches!(self.pidfd_closed, PidfdClosed)
    }
    pub(crate) fn pipe_closures(&self) -> (&FixedEnginePipeClosed, &FixedEnginePipeClosed) {
        (&self.stdout, &self.stderr)
    }
}

pub(crate) struct FixedEngineFileClosed {
    owner_id: Uuid,
    close_operation_id: Uuid,
    path: PathBuf,
    object_version: String,
    sha256: [u8; 32],
}
impl FixedEngineFileClosed {
    pub(crate) fn owner_id(&self) -> Uuid {
        self.owner_id
    }
    pub(crate) fn close_operation_id(&self) -> Uuid {
        self.close_operation_id
    }
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
    pub(crate) fn object_version(&self) -> &str {
        &self.object_version
    }
    pub(crate) fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }
}

/// Attested by the collector that owned the dependency-slot iterator: the
/// number of prearmed File slots it never opened. Slots are handed out in
/// order (producer first), so the opened set is exactly the prefix
/// `[0, file_slots.len() - count)`. Only `collect_fixed_engine_with_continuous` constructs it.
pub(crate) struct FixedEngineUnusedSlots {
    count: u16,
}
impl FixedEngineUnusedSlots {
    pub(crate) fn count(&self) -> u16 {
        self.count
    }
}

pub(crate) struct FixedEngineNativeCompletion {
    pub(crate) unused_slots: FixedEngineUnusedSlots,
    pub(crate) producer_path: PathBuf,
    pub(crate) producer_object_version: String,
    pub(crate) producer_sha256: String,
    pub(crate) dependencies: Vec<(PathBuf, String)>,
    pub(crate) media_digest: String,
    pub(crate) build_line: String,
    pub(crate) boot_id: Option<Uuid>,
    pub(crate) version_root: FixedEngineRootClosed,
    pub(crate) dependency_root: FixedEngineRootClosed,
    pub(crate) closed_files: Vec<FixedEngineFileClosed>,
    pub(crate) hash_buffer: FixedEngineHashBufferClosed,
}

/// Both version and dependency roots stayed unentered. The engine collector
/// matched and positively closed every File it opened, in the original plan's
/// contiguous file-slot prefix, and released its charged hash buffer.
pub(crate) struct FixedEnginePrelaunchClose {
    closed_file_prefix: u16,
}
impl FixedEnginePrelaunchClose {
    pub(crate) fn closed_file_prefix(&self) -> u16 {
        self.closed_file_prefix
    }
}

/// An error is kept in the original P task book. This type intentionally has
/// no clone or positive-close conversion: a partially entered native command
/// must remain charged until its original handles are resolved.
#[allow(dead_code)] // The recovery path is added only after the native close proof.
pub(crate) struct FixedEngineNativeFailure {
    pub(crate) error: io::Error,
    pub(crate) phase: FixedEngineFailurePhase,
    command: Option<EngineCommandCustody>,
    version_root: Option<FixedEngineRootClosed>,
    dependency_root: Option<FixedEngineRootClosed>,
    closed_files: Vec<FixedEngineFileClosed>,
    hash_buffer: Option<FixedEngineHashBufferClosed>,
    live_file: Option<BoundEngineFile>,
    held_package: Option<PreparedEnginePackage>,
    prelaunch_close: Option<FixedEnginePrelaunchClose>,
    sealed_command: Option<Box<native::SealedEngineCustody>>,
    live_hash_buffer: Option<BoundHashBuffer>,
    cleanup_closed_file: Option<(Uuid, Uuid, PathBuf)>,
    uncertain_native_fds: Vec<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FixedEngineFailurePhase {
    BeforeNativeEntry,
    VersionEntered,
    VersionClosedDependencyUnentered,
    DependencyEntered,
    BothRootsClosedFilesPartial,
    AllNativeClosedLogicalFailure,
}

/// Original child/job/pipe/pidfd ownership at an uncertain boundary. Merely
/// retaining these fields never represents a settlement or a close receipt.
#[allow(dead_code)]
struct EngineCommandCustody {
    child: Option<tokio::process::Child>,
    job: Option<ChildJob>,
    anchor: Option<tokio::io::unix::AsyncFd<SharedPidfd>>,
    pidfd_owner: Option<Arc<OwnedFd>>,
    stdout: Option<BoundPipeReader<tokio::process::ChildStdout>>,
    stderr: Option<BoundPipeReader<tokio::process::ChildStderr>>,
    stdout_closed: Option<FixedEnginePipeClosed>,
    stderr_closed: Option<FixedEnginePipeClosed>,
    reaped_status: Option<std::process::ExitStatus>,
    original_group_absent: bool,
    pidfd_checked_closed: bool,
    uncertain_native_fds: Vec<i32>,
}

impl EngineCommandCustody {
    fn new(child: Option<tokio::process::Child>, job: Option<ChildJob>) -> Self {
        Self {
            child,
            job,
            anchor: None,
            stdout: None,
            stderr: None,
            pidfd_owner: None,
            stdout_closed: None,
            stderr_closed: None,
            reaped_status: None,
            original_group_absent: false,
            pidfd_checked_closed: false,
            uncertain_native_fds: Vec::new(),
        }
    }

    /// Retry only the original owners retained after an uncertain command.
    /// This is cleanup, never a root-close proof: the successful-command
    /// identity and bounded output observations may already be unavailable.
    async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        let group = self
            .child
            .as_ref()
            .and_then(tokio::process::Child::id)
            .and_then(|pid| libc::pid_t::try_from(pid).ok());
        if let Some(group) = group {
            signal_original_group(group)?;
        }
        if let Some(child) = self.child.as_mut() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let status = tokio::time::timeout(remaining, child.wait())
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "original engine child cleanup deadline",
                    )
                })??;
            self.reaped_status = Some(status);
        }
        if let Some(group) = group {
            observe_original_group_absent(group, deadline).await?;
            self.original_group_absent = true;
        }
        if let Some(stdout) = self.stdout.as_mut() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let drained = tokio::time::timeout(remaining, read_bounded(stdout))
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "original engine stdout cleanup deadline",
                    )
                })??;
            let owner = self.stdout.take().expect("retained original stdout");
            match owner.checked_close(drained.len()) {
                Ok(closed) => self.stdout_closed = Some(closed),
                Err((error, raw)) => {
                    self.uncertain_native_fds.push(raw);
                    return Err(error);
                }
            }
        }
        if let Some(stderr) = self.stderr.as_mut() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let drained = tokio::time::timeout(remaining, read_bounded(stderr))
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "original engine stderr cleanup deadline",
                    )
                })??;
            let owner = self.stderr.take().expect("retained original stderr");
            match owner.checked_close(drained.len()) {
                Ok(closed) => self.stderr_closed = Some(closed),
                Err((error, raw)) => {
                    self.uncertain_native_fds.push(raw);
                    return Err(error);
                }
            }
        }
        if let Some(anchor) = self.anchor.take() {
            drop(anchor.into_inner());
        }
        if let Some(owner) = self.pidfd_owner.take() {
            match Arc::try_unwrap(owner) {
                Ok(fd) => match checked_close_owned_fd(fd) {
                    Ok(()) => self.pidfd_checked_closed = true,
                    Err((error, raw)) => {
                        self.uncertain_native_fds.push(raw);
                        return Err(error);
                    }
                },
                Err(owner) => {
                    self.pidfd_owner = Some(owner);
                    return Err(io::Error::other("original engine pidfd has another owner"));
                }
            }
        }
        drop(self.child.take());
        drop(self.job.take());
        Ok(())
    }
}

struct SharedPidfd(Arc<OwnedFd>);
impl AsRawFd for SharedPidfd {
    fn as_raw_fd(&self) -> i32 {
        self.0.as_raw_fd()
    }
}

impl FixedEngineNativeFailure {
    fn at(
        error: io::Error,
        phase: FixedEngineFailurePhase,
        command: Option<EngineCommandCustody>,
    ) -> Self {
        Self {
            error,
            phase,
            command,
            version_root: None,
            dependency_root: None,
            closed_files: Vec::new(),
            hash_buffer: None,
            live_file: None,
            held_package: None,
            prelaunch_close: None,
            sealed_command: None,
            live_hash_buffer: None,
            cleanup_closed_file: None,
            uncertain_native_fds: Vec::new(),
        }
    }

    fn with_version(mut self, version: FixedEngineRootClosed) -> Self {
        self.version_root = Some(version);
        self
    }

    fn with_dependency(mut self, dependency: FixedEngineRootClosed) -> Self {
        self.dependency_root = Some(dependency);
        self
    }

    fn with_live_file(mut self, owner: BoundEngineFile) -> Self {
        self.live_file = Some(owner);
        self
    }

    fn with_held_package(mut self, package: Option<PreparedEnginePackage>) -> Self {
        self.held_package = package;
        self
    }

    fn with_files(
        mut self,
        files: Vec<FixedEngineFileClosed>,
        hash_buffer: Option<FixedEngineHashBufferClosed>,
    ) -> Self {
        self.closed_files = files;
        self.hash_buffer = hash_buffer;
        self
    }

    fn with_file_failure(
        mut self,
        failure: EngineFileFailure,
        files: Vec<FixedEngineFileClosed>,
        buffer: BoundHashBuffer,
    ) -> Self {
        self.error = failure.error;
        self.closed_files = files;
        self.live_file = failure.owner;
        self.live_hash_buffer = Some(buffer);
        if let Some(raw) = failure.uncertain_fd {
            self.uncertain_native_fds.push(raw);
        }
        self
    }

    pub(crate) fn take_prelaunch_close(&mut self) -> Option<FixedEnginePrelaunchClose> {
        self.prelaunch_close.take()
    }

    /// Called only when the admitted package's preflight refused, before
    /// either engine root or any of its pipes could have entered.
    fn close_refused_package(&mut self, task: &FixedPlanningEngineTaskV1) -> io::Result<()> {
        let package = self
            .held_package
            .as_mut()
            .ok_or_else(|| io::Error::other("original engine package custody is missing"))?;
        let producer = self
            .live_file
            .as_ref()
            .ok_or_else(|| io::Error::other("original engine producer custody is missing"))?;
        let buffer = package
            .buffer
            .as_ref()
            .ok_or_else(|| io::Error::other("original engine hash buffer custody is missing"))?;
        let original_files =
            std::iter::once(producer).chain(package.files.iter().map(|file| &file.owner));
        let used = package.files.len() + 1;
        if used > task.file_slots.len()
            || used > FIXED_PLANNING_ENGINE_MAX_OBJECTS
            || original_files.zip(&task.file_slots).any(|(file, slot)| {
                file.owner_id != slot.owner_id.uuid()
                    || file.close_operation_id != slot.close_operation_id.uuid()
            })
            || buffer.owner_id != task.hash_buffer_owner_id.uuid()
            || buffer.close_operation_id != task.hash_buffer_close_operation_id.uuid()
        {
            return Err(io::Error::other(
                "preflight file custody differs from its original plan",
            ));
        }
        let closed_file_prefix = u16::try_from(used).map_err(io::Error::other)?;
        let producer = self
            .live_file
            .take()
            .expect("original producer verified above");
        for file in std::iter::once(producer).chain(package.files.drain(..).map(|file| file.owner))
        {
            if let Err((error, raw)) = checked_close_owned_fd(file.file.into()) {
                self.uncertain_native_fds.push(raw);
                // Continue closing the other original handles, but withhold
                // the proof if any checked close was indeterminate.
                self.error = error;
            }
        }
        let package = self
            .held_package
            .take()
            .expect("original package verified above");
        self.hash_buffer = package.buffer.map(BoundHashBuffer::checked_close);
        if !self.uncertain_native_fds.is_empty() {
            return Err(io::Error::other(
                "an original preflight descriptor close was uncertain",
            ));
        }
        self.prelaunch_close = Some(FixedEnginePrelaunchClose { closed_file_prefix });
        Ok(())
    }

    /// Maintenance may retry this on the already-entered original P owner.
    /// An unsuccessful close keeps the owner here; raw descriptor tombstones
    /// are diagnostic only and are never passed to `close` on a later retry.
    pub(crate) async fn retry_cleanup(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(original) = self.sealed_command.as_mut() {
            original.retry_cleanup(deadline).await?;
            self.sealed_command = None;
        }
        if let Some(command) = self.command.as_mut() {
            command.retry_cleanup(deadline).await?;
        }
        if let Some(owner) = self.live_file.take() {
            let bound = (owner.owner_id, owner.close_operation_id, owner.path.clone());
            if let Err((error, raw)) = checked_close_owned_fd(owner.file.into()) {
                self.uncertain_native_fds.push(raw);
                return Err(error);
            }
            self.cleanup_closed_file = Some(bound);
        }
        if let Some(package) = self.held_package.as_mut() {
            while let Some(original) = package.files.pop() {
                if let Err((error, raw)) = checked_close_owned_fd(original.owner.file.into()) {
                    self.uncertain_native_fds.push(raw);
                    return Err(error);
                }
            }
        }
        if let Some(package) = self.held_package.take() {
            self.hash_buffer = package.buffer.map(BoundHashBuffer::checked_close);
        }
        if let Some(buffer) = self.live_hash_buffer.take() {
            self.hash_buffer = Some(buffer.checked_close());
        }
        Ok(())
    }
}

impl From<io::Error> for FixedEngineNativeFailure {
    /// Only original task setup before its start latch uses this conversion.
    fn from(error: io::Error) -> Self {
        Self::at(error, FixedEngineFailurePhase::BeforeNativeEntry, None)
    }
}

struct ClosedCommand {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    root: FixedEngineRootClosed,
}

fn engine_object_version(metadata: &std::fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec()
    )
}

fn resolve_executable_path(locator: &str) -> io::Result<PathBuf> {
    let path = Path::new(locator);
    if path.components().count() > 1 {
        return std::fs::canonicalize(path);
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .map(|directory| directory.join(locator))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "engine executable not found"))
        .and_then(std::fs::canonicalize)
}

fn dependency_paths_from_report(report: &[u8]) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for line in String::from_utf8_lossy(report).lines() {
        if line.contains("=> not found") {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "unresolved FFmpeg dependency",
            ));
        }
        let trimmed = line.trim();
        let candidate = trimmed
            .split_once("=>")
            .map_or(trimmed, |(_, rest)| rest.trim())
            .split_whitespace()
            .next()
            .unwrap_or_default();
        if candidate.starts_with('/') {
            paths.push(std::fs::canonicalize(candidate)?);
        }
    }
    Ok(paths)
}

fn checked_close_owned_fd(fd: OwnedFd) -> Result<(), (io::Error, i32)> {
    let raw = fd.into_raw_fd();
    if unsafe { libc::close(raw) } == 0 {
        Ok(())
    } else {
        Err((io::Error::last_os_error(), raw))
    }
}

/// The IDs are bound in the same operation that opens the original File.
/// Only this wrapper can turn its consumed File into a close record.
struct BoundEngineFile {
    file: std::fs::File,
    owner_id: Uuid,
    close_operation_id: Uuid,
    path: PathBuf,
}
struct EngineFileFailure {
    error: io::Error,
    owner: Option<BoundEngineFile>,
    uncertain_fd: Option<i32>,
}
impl EngineFileFailure {
    fn held(error: io::Error, owner: BoundEngineFile) -> Self {
        Self {
            error,
            owner: Some(owner),
            uncertain_fd: None,
        }
    }
}
impl BoundEngineFile {
    fn open(
        path: PathBuf,
        slot: &crate::resource_custody::codec_v2::FixedPlanningEngineFileSlotV1,
    ) -> io::Result<Self> {
        // The executable locator and dependency report already resolve to
        // canonical paths. A replacement link or FIFO must not redirect or
        // stall the original owner's open.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        Ok(Self {
            file,
            owner_id: slot.owner_id.uuid(),
            close_operation_id: slot.close_operation_id.uuid(),
            path,
        })
    }
    fn checked_close(
        self,
        object_version: String,
        sha256: [u8; 32],
    ) -> Result<FixedEngineFileClosed, EngineFileFailure> {
        if let Err((error, raw)) = checked_close_owned_fd(self.file.into()) {
            return Err(EngineFileFailure {
                error,
                owner: None,
                uncertain_fd: Some(raw),
            });
        }
        Ok(FixedEngineFileClosed {
            owner_id: self.owner_id,
            close_operation_id: self.close_operation_id,
            path: self.path,
            object_version,
            sha256,
        })
    }
}

struct BoundHashBuffer {
    bytes: Vec<u8>,
    owner_id: Uuid,
    close_operation_id: Uuid,
}
impl BoundHashBuffer {
    fn new(task: &FixedPlanningEngineTaskV1) -> Self {
        Self {
            bytes: vec![0u8; HASH_BUFFER_BYTES],
            owner_id: task.hash_buffer_owner_id.uuid(),
            close_operation_id: task.hash_buffer_close_operation_id.uuid(),
        }
    }
    fn checked_close(self) -> FixedEngineHashBufferClosed {
        let capacity_bytes = self.bytes.capacity();
        drop(self.bytes);
        FixedEngineHashBufferClosed {
            owner_id: self.owner_id,
            close_operation_id: self.close_operation_id,
            capacity_bytes,
        }
    }
}

fn hash_original_file(
    path: PathBuf,
    slot: &crate::resource_custody::codec_v2::FixedPlanningEngineFileSlotV1,
    buffer: &mut BoundHashBuffer,
    deadline: Instant,
) -> Result<FixedEngineFileClosed, EngineFileFailure> {
    let owner = BoundEngineFile::open(path, slot).map_err(|error| EngineFileFailure {
        error,
        owner: None,
        uncertain_fd: None,
    })?;
    hash_bound_file(owner, buffer, deadline)
}

fn hash_bound_file(
    mut owner: BoundEngineFile,
    buffer: &mut BoundHashBuffer,
    deadline: Instant,
) -> Result<FixedEngineFileClosed, EngineFileFailure> {
    match remembered_or_read(&mut owner.file, buffer, deadline) {
        Ok(value) => owner.checked_close(value.version, value.sha256),
        Err(error) => Err(EngineFileFailure::held(error, owner)),
    }
}

/// The digest of a held engine object, read only when this process has not
/// already read the same unchanged file. The sealed package path keeps reading:
/// it checks the bytes against an audited image before they run.
fn remembered_or_read(
    file: &mut std::fs::File,
    buffer: &mut BoundHashBuffer,
    deadline: Instant,
) -> io::Result<EngineFingerprint> {
    check_original_engine_entry(deadline, None)?;
    let held = file.metadata()?;
    let identity = SourceIdentity::from_metadata(&held);
    if let Some(sha256) = identity.remembered_digest() {
        return Ok(EngineFingerprint {
            version: engine_object_version(&held),
            sha256,
        });
    }
    let hash_started = std::time::SystemTime::now();
    let read = fingerprint_file(file, buffer, deadline, None)?;
    if read.version == engine_object_version(&held) {
        identity.remember_digest(read.sha256, hash_started);
    }
    Ok(read)
}

struct EngineFingerprint {
    version: String,
    sha256: [u8; 32],
}

fn fingerprint_file(
    file: &mut std::fs::File,
    buffer: &mut BoundHashBuffer,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> io::Result<EngineFingerprint> {
    // The exec/ldd child receives a descriptor duplicate of this open file
    // description. Its offset may have moved before the original root exited.
    check_original_engine_entry(deadline, continuous)?;
    file.seek(SeekFrom::Start(0))?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > MAX_OBJECT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "engine object exceeds fixed regular-file bound",
        ));
    }
    let version = engine_object_version(&before);
    let mut digest = Sha256::new();
    loop {
        check_original_engine_entry(deadline, continuous)?;
        let read = file.read(&mut buffer.bytes)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer.bytes[..read]);
    }
    let after = file.metadata()?;
    if engine_object_version(&after) != version {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "engine object changed while hashing",
        ));
    }
    Ok(EngineFingerprint {
        version,
        sha256: digest.finalize().into(),
    })
}

struct HeldPackageFile {
    owner: BoundEngineFile,
    fingerprint: Option<EngineFingerprint>,
}

struct PreparedEnginePackage {
    files: Vec<HeldPackageFile>,
    producer: Option<EngineFingerprint>,
    buffer: Option<BoundHashBuffer>,
}

impl PreparedEnginePackage {
    fn open_before_entry(
        &mut self,
        package: &package::FixedEnginePackage,
        task: &FixedPlanningEngineTaskV1,
        producer: &mut BoundEngineFile,
        deadline: Instant,
        continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    ) -> io::Result<()> {
        let mut slots = task.file_slots.iter().skip(1);
        let buffer = self.buffer.as_mut().expect("prearmed package hash buffer");
        let verified = fingerprint_file(&mut producer.file, buffer, deadline, continuous)?;
        if package.objects.get(&producer.path) != Some(&verified.sha256) {
            return Err(io::Error::other(
                "FFmpeg did not match its audited package image",
            ));
        }
        producer.file.seek(SeekFrom::Start(0))?;
        self.producer = Some(verified);
        self.files
            .try_reserve_exact(package.objects.len() - 1)
            .map_err(io::Error::other)?;
        if self.files.capacity() > FIXED_PLANNING_ENGINE_MAX_OBJECTS {
            return Err(io::Error::other(
                "FFmpeg package file inventory exceeds its bound",
            ));
        }
        for (path, expected) in &package.objects {
            if path == &producer.path {
                continue;
            }
            check_original_engine_entry(deadline, continuous)?;
            let slot = slots
                .next()
                .ok_or_else(|| io::Error::other("FFmpeg package has no original file slot"))?;
            let owner = BoundEngineFile::open(path.clone(), slot)?;
            self.files.push(HeldPackageFile {
                owner,
                fingerprint: None,
            });
            let original = self.files.last_mut().expect("original file was retained");
            let verified =
                fingerprint_file(&mut original.owner.file, buffer, deadline, continuous)?;
            if &verified.sha256 != expected {
                return Err(io::Error::other(
                    "FFmpeg package object differed before entry",
                ));
            }
            original.fingerprint = Some(verified);
        }
        self.files.reverse();
        Ok(())
    }
}

fn close_preverified_file(
    owner: BoundEngineFile,
    fingerprint: EngineFingerprint,
) -> Result<FixedEngineFileClosed, EngineFileFailure> {
    let metadata = match owner.file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => return Err(EngineFileFailure::held(error, owner)),
    };
    if engine_object_version(&metadata) != fingerprint.version {
        return Err(EngineFileFailure::held(
            io::Error::other("verified FFmpeg object changed after original entry"),
            owner,
        ));
    }
    owner.checked_close(fingerprint.version, fingerprint.sha256)
}

struct BoundPipeReader<R> {
    reader: R,
    owner_id: Uuid,
    close_operation_id: Uuid,
}
trait EngineOwnedPipe: tokio::io::AsyncRead + Unpin + AsRawFd {
    fn into_engine_owned_fd(self) -> io::Result<OwnedFd>;
}
impl EngineOwnedPipe for tokio::process::ChildStdout {
    fn into_engine_owned_fd(self) -> io::Result<OwnedFd> {
        self.into_owned_fd()
    }
}
impl EngineOwnedPipe for tokio::process::ChildStderr {
    fn into_engine_owned_fd(self) -> io::Result<OwnedFd> {
        self.into_owned_fd()
    }
}
impl<R> BoundPipeReader<R> {
    fn new(reader: R, owner_id: Uuid, close_operation_id: Uuid) -> Self {
        Self {
            reader,
            owner_id,
            close_operation_id,
        }
    }
}
impl<R: EngineOwnedPipe> BoundPipeReader<R> {
    fn checked_close(
        self,
        drained_bytes: usize,
    ) -> Result<FixedEnginePipeClosed, (io::Error, i32)> {
        let raw = self.reader.as_raw_fd();
        let fd = self
            .reader
            .into_engine_owned_fd()
            .map_err(|error| (error, raw))?;
        checked_close_owned_fd(fd)?;
        Ok(FixedEnginePipeClosed {
            owner_id: self.owner_id,
            close_operation_id: self.close_operation_id,
            drained_bytes,
        })
    }
}
async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    owner: &mut BoundPipeReader<R>,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let count = owner.reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        if bytes
            .len()
            .checked_add(count)
            .is_none_or(|length| length > MAX_COMMAND_OUTPUT_BYTES)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "engine command output exceeded fixed bound",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    Ok(bytes)
}

fn signal_original_group(pid: libc::pid_t) -> io::Result<bool> {
    if unsafe { libc::kill(-pid, libc::SIGKILL) } == 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

async fn observe_original_group_absent(pid: libc::pid_t, deadline: Instant) -> io::Result<()> {
    loop {
        if unsafe { libc::kill(-pid, 0) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            if error.raw_os_error() != Some(libc::EPERM) {
                return Err(error);
            }
        }
        // Orphaned members a container's PID 1 never reaps stay in the group
        // as zombies; a group whose every remaining thread is dead is closed.
        if crate::process::bounded::source_group_quiescent(pid, false)
            .await
            .unwrap_or(false)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "original engine process group has not exited",
            ));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Each root and pipe keeps its distinct prearmed owner/close identity in the original measured command frame without a new heap request."
)]
async fn run_original_command(
    executable: &Path,
    args: &[&Path],
    version: bool,
    held_producer: Option<&BoundEngineFile>,
    close_operation_id: Uuid,
    stdout_owner_id: Uuid,
    stdout_close_operation_id: Uuid,
    stderr_owner_id: Uuid,
    stderr_close_operation_id: Uuid,
    phase: FixedEngineFailurePhase,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> Result<ClosedCommand, FixedEngineNativeFailure> {
    if close_operation_id.is_nil() {
        return Err(FixedEngineNativeFailure::at(
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "engine root has no prearmed close operation",
            ),
            phase,
            None,
        ));
    }
    check_original_engine_entry(deadline, continuous)
        .map_err(|error| FixedEngineNativeFailure::at(error, phase, None))?;
    let held_producer_fd = held_producer.map(|owner| owner.file.as_raw_fd());
    let held_producer_owner_id = held_producer.map(|owner| owner.owner_id);
    let held_path = held_producer_fd.map(|fd| PathBuf::from(format!("/proc/self/fd/{fd}")));
    let launch = if version {
        held_path.as_deref().unwrap_or(executable)
    } else {
        executable
    };
    let mut command = tokio::process::Command::new(launch);
    // Match the existing media-engine digest capture argv exactly.
    if version {
        command.arg("-version");
    } else if let Some(path) = held_path.as_ref() {
        command.arg(path);
    } else {
        for arg in args {
            command.arg(arg);
        }
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if let Some(original) = held_producer_fd {
                // The forked child already owns the original descriptor copy.
                // Clear CLOEXEC only there, keeping the parent File sealed from
                // unrelated concurrent launches and avoiding a fixed-fd clash.
                if libc::fcntl(original, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    check_original_engine_entry(deadline, continuous)
        .map_err(|error| FixedEngineNativeFailure::at(error, phase, None))?;
    let (child, child_job) = match spawn_job_custodied(&mut command, ENGINE_WORK) {
        Ok(value) => value,
        Err(failure) => {
            let failure = *failure;
            return Err(FixedEngineNativeFailure::at(
                failure.error,
                phase,
                Some(EngineCommandCustody::new(failure.child, failure.job)),
            ));
        }
    };
    let mut custody = EngineCommandCustody::new(Some(child), Some(child_job));
    let Some(pid) = custody.child.as_ref().and_then(tokio::process::Child::id) else {
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("engine child has no PID"),
            phase,
            Some(custody),
        ));
    };
    let identity = match ProcessObserver::new(pid).snapshot(Instant::now()).counters {
        Metric::Known(counters) if counters.identity.pid == pid => counters.identity,
        _ => {
            if let Ok(group) = libc::pid_t::try_from(pid) {
                let _ = signal_original_group(group);
            }
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("engine original process identity unknown"),
                phase,
                Some(custody),
            ));
        }
    };
    let raw_pid = match libc::pid_t::try_from(pid) {
        Ok(value) => value,
        Err(_) => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("engine PID outside process-group range"),
                phase,
                Some(custody),
            ));
        }
    };
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw_pid, 0) };
    if pidfd < 0 {
        let error = io::Error::last_os_error();
        let _ = signal_original_group(raw_pid);
        return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
    }
    let pidfd = match i32::try_from(pidfd) {
        Ok(fd) => unsafe { OwnedFd::from_raw_fd(fd) },
        Err(_) => {
            let _ = signal_original_group(raw_pid);
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("engine pidfd outside descriptor range"),
                phase,
                Some(custody),
            ));
        }
    };
    custody.pidfd_owner = Some(Arc::new(pidfd));
    let anchor = match tokio::io::unix::AsyncFd::new(SharedPidfd(Arc::clone(
        custody.pidfd_owner.as_ref().expect("original pidfd"),
    ))) {
        Ok(value) => value,
        Err(error) => {
            let _ = signal_original_group(raw_pid);
            return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
        }
    };
    custody.anchor = Some(anchor);
    let Some(stdout) = custody.child.as_mut().and_then(|child| child.stdout.take()) else {
        let _ = signal_original_group(raw_pid);
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("engine stdout missing"),
            phase,
            Some(custody),
        ));
    };
    custody.stdout = Some(BoundPipeReader::new(
        stdout,
        stdout_owner_id,
        stdout_close_operation_id,
    ));
    let Some(stderr) = custody.child.as_mut().and_then(|child| child.stderr.take()) else {
        let _ = signal_original_group(raw_pid);
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("engine stderr missing"),
            phase,
            Some(custody),
        ));
    };
    custody.stderr = Some(BoundPipeReader::new(
        stderr,
        stderr_owner_id,
        stderr_close_operation_id,
    ));
    // Diagnostic-only gate: the SAME child, Job, pidfd and both pipes are
    // installed above. PID observation does not assert the child is running.
    #[cfg(any(test, feature = "fixtures"))]
    fixtures::after_native_custody(close_operation_id, pid).await;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let observed = tokio::time::timeout(remaining, async {
        tokio::join!(
            read_bounded(custody.stdout.as_mut().expect("original stdout")),
            read_bounded(custody.stderr.as_mut().expect("original stderr")),
            async {
                // The original pidfd remains level-ready until its held
                // owner is closed; retain the readiness guard through signal.
                let _ready = custody
                    .anchor
                    .as_ref()
                    .expect("original pidfd")
                    .readable()
                    .await?;
                signal_original_group(raw_pid)
            },
            custody.child.as_mut().expect("original child").wait(),
        )
    })
    .await;
    let (stdout, stderr, signal, status) = match observed {
        Ok(value) => value,
        Err(_) => {
            let _ = signal_original_group(raw_pid);
            return Err(FixedEngineNativeFailure::at(
                io::Error::new(io::ErrorKind::TimedOut, "engine original command deadline"),
                phase,
                Some(custody),
            ));
        }
    };
    let signal = match signal {
        Ok(value) => value,
        Err(error) => return Err(FixedEngineNativeFailure::at(error, phase, Some(custody))),
    };
    let stdout = match stdout {
        Ok(value) => value,
        Err(error) => return Err(FixedEngineNativeFailure::at(error, phase, Some(custody))),
    };
    let stderr = match stderr {
        Ok(value) => value,
        Err(error) => return Err(FixedEngineNativeFailure::at(error, phase, Some(custody))),
    };
    let status = match status {
        Ok(value) => value,
        Err(error) => return Err(FixedEngineNativeFailure::at(error, phase, Some(custody))),
    };
    if !status.success() {
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("engine original command failed"),
            phase,
            Some(custody),
        ));
    }
    if let Err(error) = observe_original_group_absent(raw_pid, deadline).await {
        return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
    }
    let session_closed = if signal {
        SessionClosed::KilledOriginalGroupAndObservedAbsent
    } else {
        SessionClosed::OriginalGroupAlreadyAbsent
    };
    let stdout_closed = match custody
        .stdout
        .take()
        .expect("original stdout")
        .checked_close(stdout.len())
    {
        Ok(closed) => closed,
        Err((error, raw)) => {
            custody.uncertain_native_fds.push(raw);
            return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
        }
    };
    custody.stdout_closed = Some(stdout_closed);
    let stderr_closed = match custody
        .stderr
        .take()
        .expect("original stderr")
        .checked_close(stderr.len())
    {
        Ok(closed) => closed,
        Err((error, raw)) => {
            custody.uncertain_native_fds.push(raw);
            return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
        }
    };
    custody.stderr_closed = Some(stderr_closed);
    let anchor = custody.anchor.take().expect("original pidfd").into_inner();
    drop(anchor);
    let fd = match Arc::try_unwrap(custody.pidfd_owner.take().expect("original pidfd owner")) {
        Ok(fd) => fd,
        Err(shared) => {
            custody.pidfd_owner = Some(shared);
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("original pidfd still has an alias"),
                phase,
                Some(custody),
            ));
        }
    };
    if let Err((error, raw)) = checked_close_owned_fd(fd) {
        custody.uncertain_native_fds.push(raw);
        return Err(FixedEngineNativeFailure::at(error, phase, Some(custody)));
    }
    let _ = custody.child.take();
    let _ = custody.job.take();
    Ok(ClosedCommand {
        root: FixedEngineRootClosed {
            identity,
            close_operation_id,
            exit_status: status,
            stdout: custody.stdout_closed.take().expect("closed stdout"),
            stderr: custody.stderr_closed.take().expect("closed stderr"),
            session_closed,
            pidfd_closed: PidfdClosed,
            inherited_producer_file_owner_id: held_producer_owner_id,
        },
        stdout,
        stderr,
    })
}

fn check_original_engine_entry(
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> io::Result<()> {
    if Instant::now() >= deadline
        || continuous.is_some_and(|limit| limit.entry_remaining().is_err())
    {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "original engine entry deadline",
        ));
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "Both sealed and legacy routes receive the same original root and pipe owners."
)]
async fn run_planning_engine_root(
    mode: FixedEngineCommand,
    legacy_executable: Option<&Path>,
    producer: &BoundEngineFile,
    sealed: Option<(
        &NativeFactoryRef,
        &package::FixedEnginePackage,
        &PreparedEnginePackage,
    )>,
    owners: native::EngineRootOwners,
    phase: FixedEngineFailurePhase,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
) -> Result<ClosedCommand, FixedEngineNativeFailure> {
    if let Some((factory, package, held)) = sealed {
        let mut interpreter = None;
        let mut libraries = Vec::with_capacity(held.files.len());
        for original in &held.files {
            if original.owner.path == package.interpreter {
                interpreter = Some(&original.owner.file);
            } else {
                libraries.push(&original.owner.file);
            }
        }
        let interpreter = interpreter.ok_or_else(|| {
            FixedEngineNativeFailure::at(
                io::Error::other("original audited interpreter was not retained"),
                phase,
                None,
            )
        })?;
        return native::run_sealed_engine_command(
            factory,
            mode,
            producer,
            interpreter,
            &libraries,
            owners,
            deadline,
            continuous,
            phase,
        )
        .await;
    }
    let legacy = legacy_executable.ok_or_else(|| {
        FixedEngineNativeFailure::at(
            io::Error::other("original engine command has no selected launch profile"),
            phase,
            None,
        )
    })?;
    run_original_command(
        legacy,
        &[],
        matches!(mode, FixedEngineCommand::Version),
        Some(producer),
        owners.close,
        owners.stdout.0,
        owners.stdout.1,
        owners.stderr.0,
        owners.stderr.1,
        phase,
        deadline,
        continuous,
    )
    .await
}

/// Invoke from the original, retained P task only after its durable arm. The
/// task owns the command roots and the sequential object File loop. A failure
/// does not produce a close capability; P remains held until explicit recovery.
pub(crate) async fn collect_fixed_engine_with_continuous(
    task: FixedPlanningEngineTaskV1,
    boot_id: Option<Uuid>,
    deadline: Instant,
    continuous: Option<crate::cluster::clock::ContinuousDeadline>,
    package: Option<&package::FixedEnginePackage>,
    native_factory: Option<&NativeFactoryRef>,
) -> Result<FixedEngineNativeCompletion, FixedEngineNativeFailure> {
    check_original_engine_entry(deadline, continuous.as_ref())?;
    if task.file_slots.len() != FIXED_PLANNING_ENGINE_MAX_OBJECTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "engine file-slot count differs from prearmed plan",
        )
        .into());
    }
    if native_factory.is_some()
        != package.is_some_and(|package| {
            package.interpreter().as_os_str() == task.dependency_tool_locator.as_str()
        })
    {
        return Err(io::Error::other("original engine package and launch selection differ").into());
    }
    let producer = resolve_executable_path(&task.configured_ffmpeg_locator)?;
    let dependency_tool = if native_factory.is_none() {
        Some(resolve_executable_path(&task.dependency_tool_locator)?)
    } else {
        None
    };
    check_original_engine_entry(deadline, continuous.as_ref())?;
    let mut producer_file = BoundEngineFile::open(producer.clone(), &task.file_slots[0])?;
    if let Some(package) = package {
        let verified = (|| {
            if package.producer != producer {
                return Err(io::Error::other(
                    "configured FFmpeg differs from its startup package",
                ));
            }
            let interpreter = super::contained_launch::interpreter_path(&producer_file.file)?
                .ok_or_else(|| io::Error::other("package FFmpeg has no ELF interpreter"))?
                .canonicalize()?;
            if interpreter != package.interpreter {
                return Err(io::Error::other(
                    "original FFmpeg has a different package interpreter",
                ));
            }
            Ok(())
        })();
        if let Err(error) = verified {
            return Err(FixedEngineNativeFailure::at(
                error,
                FixedEngineFailurePhase::BeforeNativeEntry,
                None,
            )
            .with_live_file(producer_file));
        }
    }
    if producer_file.file.as_raw_fd() < 3 {
        return Err(FixedEngineNativeFailure::at(
            io::Error::new(
                io::ErrorKind::InvalidData,
                "prearmed producer File occupies a child stdio descriptor",
            ),
            FixedEngineFailurePhase::BeforeNativeEntry,
            None,
        )
        .with_live_file(producer_file));
    }
    let producer_before_version = match producer_file.file.metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_OBJECT_BYTES => {
            engine_object_version(&metadata)
        }
        Ok(_) => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "prearmed producer exceeds fixed regular-file bound",
                ),
                FixedEngineFailurePhase::BeforeNativeEntry,
                None,
            )
            .with_live_file(producer_file))
        }
        Err(error) => {
            return Err(FixedEngineNativeFailure::at(
                error,
                FixedEngineFailurePhase::BeforeNativeEntry,
                None,
            )
            .with_live_file(producer_file))
        }
    };
    let mut held_package = package.map(|_| PreparedEnginePackage {
        files: Vec::new(),
        producer: None,
        buffer: Some(BoundHashBuffer::new(&task)),
    });
    if let Some((package, held)) = package.zip(held_package.as_mut()) {
        if let Err(error) = held.open_before_entry(
            package,
            &task,
            &mut producer_file,
            deadline,
            continuous.as_ref(),
        ) {
            let mut failure = FixedEngineNativeFailure::at(
                error,
                FixedEngineFailurePhase::BeforeNativeEntry,
                None,
            )
            .with_live_file(producer_file)
            .with_held_package(held_package);
            if let Err(error) = failure.close_refused_package(&task) {
                tracing::warn!(%error, "original sealed engine preflight cleanup is uncertain");
            }
            return Err(failure);
        }
    }
    let sealed = native_factory
        .zip(package)
        .zip(held_package.as_ref())
        .map(|((factory, package), held)| (factory, package, held));
    let version = run_planning_engine_root(
        FixedEngineCommand::Version,
        native_factory.is_none().then_some(&producer),
        &producer_file,
        sealed,
        native::EngineRootOwners {
            close: task.version_close_operation_id.uuid(),
            stdout: (
                task.version_stdout_owner_id.uuid(),
                task.version_stdout_close_operation_id.uuid(),
            ),
            stderr: (
                task.version_diagnostic_owner_id.uuid(),
                task.version_diagnostic_close_operation_id.uuid(),
            ),
        },
        FixedEngineFailurePhase::VersionEntered,
        deadline,
        continuous.as_ref(),
    )
    .await;
    let version = match version {
        Ok(value) => value,
        Err(failure) => {
            return Err(failure
                .with_live_file(producer_file)
                .with_held_package(held_package))
        }
    };
    let ClosedCommand {
        stdout: version_stdout,
        stderr: version_stderr,
        root: version_root,
    } = version;
    let first_line = match std::str::from_utf8(&version_stdout)
        .ok()
        .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
    {
        Some(value) => value,
        None => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "FFmpeg version output has no build line",
                ),
                FixedEngineFailurePhase::VersionClosedDependencyUnentered,
                None,
            )
            .with_version(version_root)
            .with_live_file(producer_file)
            .with_held_package(held_package))
        }
    };
    let build_line = format!("{} ({first_line})", task.configured_ffmpeg_locator);
    let dependency = match run_planning_engine_root(
        FixedEngineCommand::Dependencies,
        dependency_tool.as_deref(),
        &producer_file,
        sealed,
        native::EngineRootOwners {
            close: task.dependency_close_operation_id.uuid(),
            stdout: (
                task.dependency_stdout_owner_id.uuid(),
                task.dependency_stdout_close_operation_id.uuid(),
            ),
            stderr: (
                task.dependency_diagnostic_owner_id.uuid(),
                task.dependency_diagnostic_close_operation_id.uuid(),
            ),
        },
        FixedEngineFailurePhase::DependencyEntered,
        deadline,
        continuous.as_ref(),
    )
    .await
    {
        Ok(value) => value,
        Err(failure) => {
            return Err(failure
                .with_version(version_root)
                .with_live_file(producer_file)
                .with_held_package(held_package))
        }
    };
    let ClosedCommand {
        stdout: dependency_stdout,
        stderr: _dependency_stderr,
        root: dependency_root,
    } = dependency;
    let mut paths = match dependency_paths_from_report(&dependency_stdout) {
        Ok(value) => value,
        Err(error) => {
            return Err(FixedEngineNativeFailure::at(
                error,
                FixedEngineFailurePhase::BothRootsClosedFilesPartial,
                None,
            )
            .with_version(version_root)
            .with_dependency(dependency_root)
            .with_live_file(producer_file)
            .with_held_package(held_package))
        }
    };
    if let Some((_, package, _)) = sealed {
        paths.push(package.interpreter.clone());
    }
    paths.push(producer.clone());
    paths.sort();
    paths.dedup();
    if paths.is_empty() || paths.len() > task.file_slots.len() {
        return Err(FixedEngineNativeFailure::at(
            io::Error::new(
                io::ErrorKind::InvalidData,
                "FFmpeg dependency set exceeds prearmed file slots",
            ),
            FixedEngineFailurePhase::BothRootsClosedFilesPartial,
            None,
        )
        .with_version(version_root)
        .with_dependency(dependency_root)
        .with_live_file(producer_file)
        .with_held_package(held_package));
    }
    if package.is_some_and(|package| !paths.iter().eq(package.objects.keys())) {
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("original FFmpeg dependency paths differed from its audited package"),
            FixedEngineFailurePhase::BothRootsClosedFilesPartial,
            None,
        )
        .with_version(version_root)
        .with_dependency(dependency_root)
        .with_live_file(producer_file)
        .with_held_package(held_package));
    }
    let mut digest = Sha256::new();
    digest.update(b"plurx/fragment-index/engine\0");
    digest.update((version_stdout.len() as u64).to_be_bytes());
    digest.update(&version_stdout);
    digest.update((version_stderr.len() as u64).to_be_bytes());
    digest.update(&version_stderr);
    let mut closed_files = Vec::with_capacity(paths.len());
    let mut hash_buffer = held_package
        .as_mut()
        .and_then(|original| original.buffer.take())
        .unwrap_or_else(|| BoundHashBuffer::new(&task));
    let mut object_digests = Vec::with_capacity(paths.len());
    let mut producer_object = None;
    // Hash and checked-close the same File that both child commands inherited.
    // The remaining file slots belong only to dependency paths from ldd.
    let producer_fingerprint = held_package
        .as_mut()
        .and_then(|original| original.producer.take());
    let producer_result = match producer_fingerprint {
        Some(verified) => close_preverified_file(producer_file, verified),
        None => hash_bound_file(producer_file, &mut hash_buffer, deadline),
    };
    let producer_closed = match producer_result {
        Ok(value) => value,
        Err(file_failure) => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("original producer File failed"),
                FixedEngineFailurePhase::BothRootsClosedFilesPartial,
                None,
            )
            .with_version(version_root)
            .with_dependency(dependency_root)
            .with_file_failure(file_failure, closed_files, hash_buffer)
            .with_held_package(held_package))
        }
    };
    let mut producer_closed = Some(producer_closed);
    let mut dependency_slots = task.file_slots.iter().skip(1);
    for path in paths {
        let closed = if path == producer {
            producer_closed
                .take()
                .expect("original producer File closed once")
        } else {
            let slot = dependency_slots
                .next()
                .expect("prearmed dependency file slot");
            let result = match held_package.as_mut() {
                Some(original) => {
                    let original = original
                        .files
                        .pop()
                        .expect("audited dependency was retained");
                    debug_assert_eq!(original.owner.path, path);
                    close_preverified_file(
                        original.owner,
                        original
                            .fingerprint
                            .expect("audited dependency was verified"),
                    )
                }
                None => hash_original_file(path, slot, &mut hash_buffer, deadline),
            };
            match result {
                Ok(value) => value,
                Err(file_failure) => {
                    if let Some(producer_closed) = producer_closed.take() {
                        closed_files.push(producer_closed);
                    }
                    return Err(FixedEngineNativeFailure::at(
                        io::Error::other("original engine file failed"),
                        FixedEngineFailurePhase::BothRootsClosedFilesPartial,
                        None,
                    )
                    .with_version(version_root)
                    .with_dependency(dependency_root)
                    .with_file_failure(file_failure, closed_files, hash_buffer)
                    .with_held_package(held_package));
                }
            }
        };
        if closed.path == producer {
            producer_object = Some((
                format!("s1:{}", closed.object_version),
                hex::encode(closed.sha256),
            ));
        }
        object_digests.push(closed.sha256.to_vec());
        closed_files.push(closed);
    }
    // The prefix of slots handed out above is exactly the opened set. Attest
    // the never-opened suffix here, where the slot iterator is still owned.
    let unused = dependency_slots.count();
    let unused_slots = match u16::try_from(unused) {
        Ok(count) if closed_files.len().checked_add(unused) == Some(task.file_slots.len()) => {
            FixedEngineUnusedSlots { count }
        }
        _ => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("engine file-slot accounting differs from the opened prefix"),
                FixedEngineFailurePhase::AllNativeClosedLogicalFailure,
                None,
            )
            .with_version(version_root)
            .with_dependency(dependency_root)
            .with_files(closed_files, Some(hash_buffer.checked_close())))
        }
    };
    if package.is_some_and(|package| {
        closed_files
            .iter()
            .any(|file| package.objects.get(&file.path) != Some(&file.sha256))
    }) {
        return Err(FixedEngineNativeFailure::at(
            io::Error::other("original FFmpeg object bytes differed from its audited package"),
            FixedEngineFailurePhase::AllNativeClosedLogicalFailure,
            None,
        )
        .with_version(version_root)
        .with_dependency(dependency_root)
        .with_files(closed_files, Some(hash_buffer.checked_close())));
    }
    object_digests.sort();
    for object_digest in object_digests {
        digest.update((object_digest.len() as u64).to_be_bytes());
        digest.update(object_digest);
    }
    let (producer_object_version, producer_sha256) = match producer_object {
        Some(value) => value,
        None => {
            return Err(FixedEngineNativeFailure::at(
                io::Error::other("prearmed FFmpeg executable File was not hashed"),
                FixedEngineFailurePhase::AllNativeClosedLogicalFailure,
                None,
            )
            .with_version(version_root)
            .with_dependency(dependency_root)
            .with_files(closed_files, Some(hash_buffer.checked_close())))
        }
    };
    let producer_after = match std::fs::metadata(&producer) {
        Ok(value) => engine_object_version(&value),
        Err(error) => {
            return Err(FixedEngineNativeFailure::at(
                error,
                FixedEngineFailurePhase::AllNativeClosedLogicalFailure,
                None,
            )
            .with_version(version_root)
            .with_dependency(dependency_root)
            .with_files(closed_files, Some(hash_buffer.checked_close())))
        }
    };
    if producer_object_version != format!("s1:{producer_before_version}")
        || format!("s1:{producer_after}") != producer_object_version
    {
        return Err(FixedEngineNativeFailure::at(
            io::Error::new(
                io::ErrorKind::InvalidData,
                "configured FFmpeg object changed across version, dependency and hash collection",
            ),
            FixedEngineFailurePhase::AllNativeClosedLogicalFailure,
            None,
        )
        .with_version(version_root)
        .with_dependency(dependency_root)
        .with_files(closed_files, Some(hash_buffer.checked_close())));
    }
    let dependencies = closed_files
        .iter()
        .map(|file| (file.path.clone(), file.object_version.clone()))
        .collect();
    Ok(FixedEngineNativeCompletion {
        unused_slots,
        producer_path: producer,
        producer_object_version,
        producer_sha256,
        dependencies,
        media_digest: hex::encode(digest.finalize()),
        build_line,
        boot_id,
        version_root,
        dependency_root,
        closed_files,
        hash_buffer: hash_buffer.checked_close(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engine_object_this_process_already_read_is_not_read_again() {
        let mut path = tempfile::NamedTempFile::new().expect("engine object");
        std::io::Write::write_all(&mut path, b"installed").expect("write object");
        let mut buffer = BoundHashBuffer {
            bytes: vec![0; 16],
            owner_id: Uuid::new_v4(),
            close_operation_id: Uuid::new_v4(),
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut digest = |path: &Path| {
            let mut file = std::fs::File::open(path).expect("open object");
            remembered_or_read(&mut file, &mut buffer, deadline)
                .expect("object digest")
                .sha256
        };
        let real = |bytes: &[u8]| -> [u8; 32] { Sha256::digest(bytes).into() };
        assert_eq!(digest(path.path()), real(b"installed"));

        // A marker no read could produce shows where the digest came from.
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        SourceIdentity::from_metadata(&path.as_file().metadata().expect("metadata"))
            .remember_digest([5; 32], later);
        assert_eq!(digest(path.path()), [5; 32]);

        // An upgrade replaces the file.
        let next = path.path().with_extension("next");
        std::fs::write(&next, b"upgraded!").expect("write upgrade");
        std::fs::rename(&next, path.path()).expect("replace object");
        assert_eq!(digest(path.path()), real(b"upgraded!"));
    }

    #[tokio::test]
    async fn package_drift_retains_the_original_files_and_refuses_before_entry() {
        let (_, task) =
            super::token_tests::synthetic_completion(1, super::token_tests::SyntheticFault::None);
        let directory = tempfile::tempdir().expect("private package fixture");
        let producer_path = directory.path().join("ffmpeg");
        let verified_path = directory.path().join("lib-a");
        let drifted_path = directory.path().join("lib-b");
        std::fs::write(&producer_path, b"producer").expect("producer fixture");
        std::fs::write(&verified_path, b"library").expect("library fixture");
        std::fs::write(&drifted_path, b"changed").expect("changed library fixture");
        let package = package::FixedEnginePackage {
            producer: producer_path.clone(),
            interpreter: verified_path.clone(),
            objects: std::collections::BTreeMap::from([
                (producer_path.clone(), Sha256::digest(b"producer").into()),
                (verified_path, Sha256::digest(b"library").into()),
                (drifted_path, Sha256::digest(b"expected").into()),
            ]),
        };
        let mut producer =
            BoundEngineFile::open(producer_path, &task.file_slots[0]).expect("original producer");
        let mut held = PreparedEnginePackage {
            files: Vec::new(),
            producer: None,
            buffer: Some(BoundHashBuffer::new(&task)),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = held
            .open_before_entry(&package, &task, &mut producer, deadline, None)
            .expect_err("changed package must refuse before command entry");
        assert_eq!(held.files.len(), 2);
        assert!(held.files[0].fingerprint.is_some());
        assert!(held.files[1].fingerprint.is_none());
        let mut failure =
            FixedEngineNativeFailure::at(error, FixedEngineFailurePhase::BeforeNativeEntry, None)
                .with_live_file(producer)
                .with_held_package(Some(held));
        failure
            .close_refused_package(&task)
            .expect("close originals");
        let proof = failure
            .take_prelaunch_close()
            .expect("checked original close");
        assert_eq!(proof.closed_file_prefix(), 3);
        assert!(failure.take_prelaunch_close().is_none());
        assert!(failure.live_file.is_none() && failure.held_package.is_none());
        assert!(failure.command.is_none() && failure.uncertain_native_fds.is_empty());
        assert!(failure.hash_buffer.is_some());
    }

    #[tokio::test]
    async fn expired_engine_collect_never_resolves_the_producer() {
        let (_, mut task) =
            super::token_tests::synthetic_completion(1, super::token_tests::SyntheticFault::None);
        let directory = tempfile::tempdir().expect("private engine fixture");
        task.configured_ffmpeg_locator = directory
            .path()
            .join("absent-ffmpeg")
            .to_str()
            .expect("fixture path")
            .into();
        let failure =
            collect_fixed_engine_with_continuous(task, None, Instant::now(), None, None, None)
                .await
                .err()
                .expect("expired engine entry must refuse before file lookup");
        assert_eq!(failure.error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(failure.phase, FixedEngineFailurePhase::BeforeNativeEntry);
        assert!(failure.live_file.is_none() && failure.command.is_none());
    }

    #[tokio::test]
    async fn original_engine_child_reads_prearmed_file_after_path_replacement() {
        let cat = ["/usr/bin/cat", "/bin/cat"]
            .into_iter()
            .map(Path::new)
            .find(|path| path.is_file())
            .expect("host cat executable");
        let directory = tempfile::tempdir().expect("temporary fixture directory");
        let path = directory.path().join("producer");
        std::fs::write(&path, b"original image").expect("write original fixture");
        let owner_id = Uuid::new_v4();
        let slot = crate::resource_custody::codec_v2::FixedPlanningEngineFileSlotV1 {
            owner_id: crate::resource_custody::codec_v2::Id::new(owner_id).expect("owner id"),
            close_operation_id: crate::resource_custody::codec_v2::Id::new(Uuid::new_v4())
                .expect("close operation"),
        };
        let owner = BoundEngineFile::open(path.clone(), &slot).expect("prearmed original File");
        std::fs::rename(&path, directory.path().join("replaced")).expect("replace original path");
        let substitute = directory.path().join("substitute");
        std::fs::write(&substitute, b"replacement image").expect("write replacement");
        std::os::unix::fs::symlink(substitute, &path).expect("redirect replaced locator");
        let redirected = BoundEngineFile::open(path, &slot)
            .err()
            .expect("opening a redirected canonical path must refuse");
        assert_eq!(redirected.raw_os_error(), Some(libc::ELOOP));
        let ids = [(); 5].map(|_| Uuid::new_v4());
        let result = run_original_command(
            cat,
            &[],
            false,
            Some(&owner),
            ids[0],
            ids[1],
            ids[2],
            ids[3],
            ids[4],
            FixedEngineFailurePhase::DependencyEntered,
            Instant::now() + Duration::from_secs(5),
            None,
        )
        .await
        .unwrap_or_else(|failure| panic!("original child: {}", failure.error));
        assert_eq!(result.stdout, b"original image");
        assert_eq!(
            result.root.inherited_producer_file_owner_id(),
            Some(owner_id)
        );
    }

    #[tokio::test]
    async fn timed_out_original_engine_child_retains_and_cleans_its_own_handles() {
        let executable = ["/usr/bin/sleep", "/bin/sleep"]
            .into_iter()
            .map(Path::new)
            .find(|path| path.is_file())
            .expect("host sleep executable");
        let ids = [(); 5].map(|_| Uuid::new_v4());
        let mut failure = match run_original_command(
            executable,
            &[Path::new("60")],
            false,
            None,
            ids[0],
            ids[1],
            ids[2],
            ids[3],
            ids[4],
            FixedEngineFailurePhase::VersionEntered,
            Instant::now() + Duration::from_millis(150),
            None,
        )
        .await
        {
            Ok(_) => panic!("sleep should exceed the original command deadline"),
            Err(failure) => failure,
        };
        assert_eq!(failure.phase, FixedEngineFailurePhase::VersionEntered);
        let original = failure.command.as_ref().expect("entered original child");
        assert!(original.child.is_some());
        assert!(original.job.is_some());
        failure
            .retry_cleanup(Instant::now() + Duration::from_secs(5))
            .await
            .expect("retry original child cleanup");
        let original = failure
            .command
            .as_ref()
            .expect("retained original cleanup evidence");
        assert!(original.child.is_none());
        assert!(original.job.is_none());
        assert!(original.reaped_status.is_some());
        assert!(original.original_group_absent);
        assert!(original.stdout_closed.is_some());
        assert!(original.stderr_closed.is_some());
        assert!(original.pidfd_checked_closed);
        assert!(original.uncertain_native_fds.is_empty());
    }

    #[cfg(target_arch = "x86_64")]
    #[tokio::test]
    #[ignore = "requires a private delegated cgroup, real dynamic FFmpeg and the host ldd script"]
    async fn native_engine_roots_execute_held_ffmpeg_and_report_its_dynamic_dependencies() {
        use crate::process::contained_launch::SealedLaunchSpec;
        use crate::process::containment::NativeDomainRoot;
        use crate::resource_custody::codec_v2::{FixedPlanningEngineFileSlotV1, Id};
        use std::ffi::CString;
        use std::fs::File;

        let fixture_path = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .expect("explicit fixture path")
                .canonicalize()
                .expect("resolve the trusted lab object")
        };
        let producer = fixture_path("PLURX_TEST_DYNAMIC_FFMPEG");
        let bash = fixture_path("PLURX_TEST_LDD_SHELL");
        let ldd = fixture_path("PLURX_TEST_LDD");
        let parent = fixture_path("PLURX_TEST_CGROUP_ROOT");
        let files = tempfile::tempdir().expect("private executable fixture");
        let locator = files.path().join("ffmpeg");
        std::fs::copy(producer, &locator).expect("copy the original dynamic executable");
        let producer = BoundEngineFile::open(
            locator.clone(),
            &FixedPlanningEngineFileSlotV1 {
                owner_id: Id::new(Uuid::new_v4()).expect("owner identity"),
                close_operation_id: Id::new(Uuid::new_v4()).expect("close identity"),
            },
        )
        .expect("hold the original executable");
        std::fs::rename(&locator, files.path().join("original")).expect("move owned locator");
        std::fs::write(&locator, b"replacement cannot execute").expect("replace owned locator");
        let original = engine_object_version(&producer.file.metadata().expect("held metadata"));
        let root = NativeDomainRoot::open(&parent).expect("open original private cgroup");
        let empty_input = files.path().join("empty");
        std::fs::write(&empty_input, []).expect("empty fixture standard input");
        let arguments = |args: &[&str]| {
            args.iter()
                .map(|arg| CString::new(*arg).expect("fixed argument"))
                .collect()
        };

        let version = SealedLaunchSpec::test_executable(
            producer
                .file
                .try_clone()
                .expect("original engine descriptor"),
            File::open(empty_input).expect("open empty fixture standard input"),
            arguments(&["ffmpeg", "-version"]),
            Vec::new(),
        )
        .expect("prepare the original version command");
        let version = run_native_engine_fixture(&root, &parent, version).await;
        assert!(
            version.starts_with(b"ffmpeg version "),
            "the original dynamic FFmpeg produced its build line"
        );

        // The lab's ldd is a Bash script. Execute its held image with the
        // same held FFmpeg object as its sole dependency-scan argument.
        let dependency = SealedLaunchSpec::test_finite_executable(
            File::open(bash).expect("open the lab interpreter"),
            vec![
                File::open(ldd).expect("open the lab dependency tool"),
                producer
                    .file
                    .try_clone()
                    .expect("original engine descriptor"),
            ],
            arguments(&["bash", "/proc/self/fd/3", "/proc/self/fd/4"]),
            arguments(&["LC_ALL=C", "PATH=/usr/bin:/bin"]),
        )
        .expect("prepare the actual dynamic dependency scan");
        let report = run_native_engine_fixture(&root, &parent, dependency).await;
        let dependencies =
            dependency_paths_from_report(&report).expect("original dependency report");
        assert!(dependencies.len() < FIXED_PLANNING_ENGINE_MAX_OBJECTS);
        assert!(
            dependencies.iter().any(|path| path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("libavcodec"))),
            "a real dynamic dependency is required"
        );
        assert_eq!(
            engine_object_version(&producer.file.metadata().expect("same held metadata")),
            original
        );
        checked_close_owned_fd(producer.file.into()).expect("close the held executable");
    }

    #[cfg(target_arch = "x86_64")]
    #[tokio::test]
    #[ignore = "requires an isolated cgroup and a real pre-captured glibc FFmpeg closure"]
    async fn sealed_engine_roots_match_the_pre_captured_loader_closure() {
        use crate::process::contained_launch::{interpreter_path, SealedLaunchSpec};
        use crate::process::containment::NativeDomainRoot;
        use std::ffi::CString;
        use std::fs::File;

        let fixture = |name| PathBuf::from(std::env::var_os(name).expect("explicit fixture path"));
        let parent = fixture("PLURX_TEST_CGROUP_ROOT");
        let producer = File::open(fixture("PLURX_TEST_DYNAMIC_FFMPEG")).expect("held FFmpeg image");
        let interpreter_path = interpreter_path(&producer)
            .expect("read original ELF interpreter")
            .expect("FFmpeg must be dynamic")
            .canonicalize()
            .expect("canonicalize original interpreter");
        let interpreter = File::open(&interpreter_path).expect("hold original ELF interpreter");
        let report = std::fs::read(fixture("PLURX_TEST_ENGINE_DEPENDENCY_REPORT"))
            .expect("load the independently captured dependency fixture");
        assert!(report.len() <= MAX_COMMAND_OUTPUT_BYTES);
        let mut expected =
            dependency_paths_from_report(&report).expect("parse pre-captured dependencies");
        expected.sort();
        expected.dedup();
        assert!(expected.binary_search(&interpreter_path).is_ok());
        assert!(expected.len() > 1 && expected.len() < FIXED_PLANNING_ENGINE_MAX_OBJECTS);
        let libraries: Vec<_> = expected
            .iter()
            .filter(|path| *path != &interpreter_path)
            .map(|path| File::open(path).expect("hold an exact pre-captured DSO"))
            .collect();
        let root = NativeDomainRoot::open(&parent).expect("open original private cgroup");
        let strings = |args: &[&str]| {
            args.iter()
                .map(|arg| CString::new(*arg).expect("fixed engine argument"))
                .collect()
        };
        let empty = tempfile::NamedTempFile::new().expect("private empty standard input");
        let mut version = SealedLaunchSpec::test_executable(
            producer
                .try_clone()
                .expect("duplicate the held FFmpeg image"),
            File::open(empty.path()).expect("read-only empty standard input"),
            strings(&["ffmpeg", "-version"]),
            strings(&["LC_ALL=C"]),
        )
        .expect("prepare FFmpeg version");
        version
            .test_restrict_engine_objects(std::slice::from_ref(&interpreter), &libraries)
            .expect("restrict version to the original package files");
        let output = run_native_engine_fixture(&root, &parent, version).await;
        assert!(output.starts_with(b"ffmpeg version "));

        let mut dependency = SealedLaunchSpec::test_finite_executable(
            interpreter,
            vec![producer],
            strings(&["ld.so", "--inhibit-cache", "--list", "/proc/self/fd/3"]),
            strings(&["LC_ALL=C"]),
        )
        .expect("prepare the shell-free dependency command");
        dependency
            .test_restrict_engine_objects(&[], &libraries)
            .expect("restrict the dependency command to the same package files");
        let output = run_native_engine_fixture(&root, &parent, dependency).await;
        let mut observed = dependency_paths_from_report(&output).expect("sealed dependency report");
        // The descriptor-executed glibc loader is itself an independently
        // held ELF object. Its listing can omit its own absolute pathname.
        observed.push(interpreter_path);
        observed.sort();
        observed.dedup();
        assert!(
            observed == expected,
            "sealed dependency closure changed: expected {} objects, observed {}",
            expected.len(),
            observed.len()
        );
        println!(
            "Both sealed original engine roots closed with {} matching loader objects",
            observed.len()
        );
    }

    #[cfg(target_arch = "x86_64")]
    async fn run_native_engine_fixture(
        root: &crate::process::containment::NativeDomainRoot,
        parent: &Path,
        spec: crate::process::contained_launch::SealedLaunchSpec,
    ) -> Vec<u8> {
        use crate::process::containment::NativeDomainLimits;
        use std::os::unix::fs::MetadataExt;
        use tokio::net::unix::pipe::Receiver;

        let limits = NativeDomainLimits::new(128 * 1024 * 1024, 16).expect("finite fixture limits");
        let domain = root
            .create_domain(limits)
            .expect("create original native leaf");
        let inode = domain.identity().inode;
        let leaf = std::fs::read_dir(parent)
            .expect("read delegated root")
            .map(|entry| entry.expect("delegated entry").path())
            .find(|path| {
                path.metadata()
                    .is_ok_and(|metadata| metadata.ino() == inode)
            })
            .expect("find exact native leaf");
        for (name, expected) in [
            ("memory.max", limits.memory_bytes()),
            ("pids.max", u64::from(limits.tasks())),
        ] {
            let actual = std::fs::read_to_string(leaf.join(name)).expect("read kernel ceiling");
            assert_eq!(actual.trim().parse::<u64>(), Ok(expected));
        }

        let mut child = crate::process::contained_launch::launch(domain, spec)
            .unwrap_or_else(|_| panic!("original engine launch failed"));
        let pipe = |file: std::fs::File| {
            BoundPipeReader::new(
                Receiver::from_owned_fd(file.into()).expect("original async pipe"),
                Uuid::new_v4(),
                Uuid::new_v4(),
            )
        };
        let mut stdout = pipe(child.take_stdout().expect("root stdout"));
        let mut stderr = pipe(child.take_stderr().expect("root stderr"));
        let deadline = Instant::now() + Duration::from_secs(8);
        let (output, diagnostics) = tokio::time::timeout_at(deadline.into(), async {
            tokio::try_join!(read_bounded(&mut stdout), read_bounded(&mut stderr))
        })
        .await
        .expect("both original pipes close within the deadline")
        .expect("both original pipes stay within the engine output bound");
        for pipe in [stdout, stderr] {
            let fd = pipe
                .reader
                .into_nonblocking_fd()
                .expect("retain the exact pipe");
            checked_close_owned_fd(fd).expect("close original drained pipe");
        }
        let status = loop {
            if let Some(status) = child.try_wait().expect("reap the original engine root") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the original engine root did not exit"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
            "{}",
            String::from_utf8_lossy(&diagnostics)
        );
        let peak = std::fs::read_to_string(leaf.join("pids.peak")).expect("kernel task peak");
        assert!((1..=limits.tasks()).contains(&peak.trim().parse::<u32>().expect("task count")));
        while !child
            .try_close_native()
            .expect("close original engine leaf")
        {
            assert!(
                Instant::now() < deadline,
                "original leaf did not become extinct"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!leaf.exists(), "original engine leaf was removed");
        output
    }
}

#[cfg(test)]
#[path = "fixed_planning_engine/tests.rs"]
pub(crate) mod token_tests;

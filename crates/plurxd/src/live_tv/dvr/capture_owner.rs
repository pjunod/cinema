//! Actual capture acquisition, native operations and original task custody.
//! No inventory/physical receipt or complete memory-profile claim is made here.
use super::{SinkWriter, SinkWriterOutcome};
use crate::serving_fence::RestartAdmission;
use futures_util::FutureExt;
use std::collections::HashMap;
use std::future::Future;
use std::io::{self, Write};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{oneshot, OwnedRwLockReadGuard, RwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

// This is an admission bound, not a KnownMemoryPeak. Unknown originals retain
// their occupied slot. A full table refuses before any file/native operation.
const CAPTURE_SLOTS: usize = 64;
const TRANSPORT_SLOTS: usize = 64;
const VIEWER_OPENING_SLOTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JoinState {
    Pending,
    Joined,
    Unknown,
}

pub(super) struct OriginalTask<T> {
    state: Mutex<TaskState<T>>,
    retired: AtomicBool,
}
struct TaskState<T> {
    original: Option<JoinHandle<T>>,
    joined: bool,
    failure: Option<tokio::task::JoinError>,
}
impl<T> Default for OriginalTask<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(TaskState {
                original: None,
                joined: false,
                failure: None,
            }),
            retired: AtomicBool::new(false),
        }
    }
}
impl<T> OriginalTask<T> {
    pub(super) fn install(&self, original: JoinHandle<T>) {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(s.original.is_none() && !s.joined && s.failure.is_none());
        s.original = Some(original);
    }
    #[cfg(test)]
    pub(super) fn identity(&self) -> Option<tokio::task::Id> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .original
            .as_ref()
            .map(JoinHandle::id)
    }
    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
    pub(super) fn observe(&self) -> JoinState {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.failure.is_some() {
            return JoinState::Unknown;
        }
        if s.joined {
            return JoinState::Joined;
        }
        let Some(task) = s.original.as_mut() else {
            return JoinState::Pending;
        };
        match task.now_or_never() {
            None => JoinState::Pending,
            Some(Ok(output)) => {
                // Original output and join allocation die before the scalar
                // completion marker can permit a close/removal.
                drop(output);
                drop(s.original.take());
                s.joined = true;
                JoinState::Joined
            }
            Some(Err(error)) => {
                // Keep the same completed failed handle, never poll it twice.
                s.failure = Some(error);
                JoinState::Unknown
            }
        }
    }
}
impl<T> Drop for OriginalTask<T> {
    fn drop(&mut self) {
        let s = self
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Lifecycle loss cannot detach the only original handle. Production
        // cells have resident custody; this also protects failed setup/tests.
        if !s.joined {
            if let Some(task) = s.original.take() {
                std::mem::forget(task);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpKind {
    Open,
    Write,
    Read,
    Sync,
    Close,
}
enum NativeOutput {
    Opened { created: bool },
    Written(usize),
    Read(Vec<u8>),
    Synced,
    Closed { native: usize, error: Option<i32> },
}
struct NativeState {
    // This cell exists before open. Native jobs lock it BEFORE acquisition;
    // publication after successful open is a nonallocating Option assignment.
    file: Arc<Mutex<Option<std::fs::File>>>,
    opened: bool,
    created: bool,
    original: Option<JoinHandle<io::Result<NativeOutput>>>,
    kind: Option<OpKind>,
    failure: Option<tokio::task::JoinError>,
    close_uncertainty: Option<(usize, Option<i32>)>,
    synced: bool,
    closed: bool,
    io_failure: Option<io::ErrorKind>,
    inflight_bytes: u64,
}
struct NativeFile {
    state: Mutex<NativeState>,
    #[cfg(test)]
    hooks: Arc<NativeHooks>,
}
impl NativeFile {
    fn new() -> Self {
        Self {
            state: Mutex::new(NativeState {
                file: Arc::new(Mutex::new(None)),
                opened: false,
                created: false,
                original: None,
                kind: None,
                failure: None,
                close_uncertainty: None,
                synced: false,
                closed: false,
                io_failure: None,
                inflight_bytes: 0,
            }),
            #[cfg(test)]
            hooks: Arc::new(NativeHooks::default()),
        }
    }
    fn start(
        s: &mut NativeState,
        kind: OpKind,
        work: impl FnOnce() -> io::Result<NativeOutput> + Send + 'static,
    ) {
        assert!(s.original.is_none() && s.failure.is_none() && s.close_uncertainty.is_none());
        let (enter, registered) = tokio::sync::oneshot::channel();
        let original = tokio::task::spawn_blocking(move || {
            registered
                .blocking_recv()
                .map_err(|_| io::Error::from(io::ErrorKind::Interrupted))?;
            work()
        });
        s.kind = Some(kind);
        s.original = Some(original);
        let _ = enter.send(());
    }
    fn poll_original(
        s: &mut NativeState,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<NativeOutput>>> {
        if s.failure.is_some() || s.close_uncertainty.is_some() {
            return Poll::Ready(Err(io::ErrorKind::Other.into()));
        }
        let Some(original) = s.original.as_mut() else {
            return Poll::Ready(Ok(None));
        };
        match Pin::new(original).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                s.failure = Some(error);
                Poll::Ready(Err(io::ErrorKind::Other.into()))
            }
            Poll::Ready(Ok(result)) => {
                if let Ok(NativeOutput::Closed {
                    native,
                    error: Some(error),
                }) = &result
                {
                    s.close_uncertainty = Some((*native, Some(*error)));
                    // Keep SAME completed failed close handle and scalar result.
                    return Poll::Pending;
                }
                drop(s.original.take());
                if s.kind == Some(OpKind::Write) {
                    s.inflight_bytes = 0;
                }
                if s.kind == Some(OpKind::Sync) {
                    s.synced = true;
                }
                s.kind = None;
                if let Err(error) = &result {
                    s.io_failure = Some(error.kind());
                }
                Poll::Ready(result.map(Some))
            }
        }
    }
    fn start_open(&self, path: PathBuf, identity: bool) -> io::Result<()> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.closed || s.opened || s.original.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let cell = Arc::clone(&s.file);
        #[cfg(test)]
        let hooks = Arc::clone(&self.hooks);
        Self::start(&mut s, OpKind::Open, move || {
            let mut published = cell
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true).read(identity);
            // No allocation or fallible operation between acquired File and
            // its publication into the already-rooted original cell.
            let created = match options.open(&path) {
                Ok(file) => {
                    *published = Some(file);
                    true
                }
                Err(error) if identity && error.kind() == io::ErrorKind::AlreadyExists => {
                    *published = Some(std::fs::OpenOptions::new().read(true).open(&path)?);
                    false
                }
                Err(error) => return Err(error),
            };
            #[cfg(test)]
            {
                if let Some(gate) = hooks
                    .after_open
                    .lock()
                    .expect("fixture operation succeeds: start open")
                    .clone()
                {
                    gate.wait();
                }
                assert!(
                    !hooks.panic_after_open.load(Ordering::Acquire),
                    "injected panic after root publication"
                );
            }
            Ok(NativeOutput::Opened { created })
        });
        Ok(())
    }
    fn poll_open(&self, cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.opened {
            return Poll::Ready(Ok(s.created));
        }
        match Self::poll_original(&mut s, cx) {
            Poll::Ready(Ok(Some(NativeOutput::Opened { created }))) => {
                s.opened = true;
                s.created = created;
                Poll::Ready(Ok(created))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            _ => Poll::Pending,
        }
    }
    fn poll_write(&self, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.original.is_none() {
            if !s.opened || s.closed {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            if bytes.len() as u64 > super::DVR_SINK_QUEUE_BYTES {
                return Poll::Ready(Err(io::ErrorKind::InvalidInput.into()));
            }
            let file = Arc::clone(&s.file);
            s.inflight_bytes = bytes.len() as u64;
            let bytes = bytes.to_vec();
            // Track the actual selected Vec capacity; allocator/executor and
            // constructor peaks remain Unknown, not inferred from wire length.
            let capacity = bytes.capacity() as u64;
            if capacity > super::DVR_SINK_QUEUE_BYTES {
                drop(bytes);
                s.inflight_bytes = 0;
                return Poll::Ready(Err(io::ErrorKind::OutOfMemory.into()));
            }
            s.inflight_bytes = capacity;
            #[cfg(test)]
            let hooks = Arc::clone(&self.hooks);
            s.synced = false;
            Self::start(&mut s, OpKind::Write, move || {
                #[cfg(test)]
                if let Some(gate) = hooks
                    .write
                    .lock()
                    .expect("fixture operation succeeds: poll write")
                    .clone()
                {
                    gate.wait();
                }
                let file = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let file = file.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
                let len = bytes.len();
                (&*file).write_all(&bytes)?;
                Ok(NativeOutput::Written(len))
            });
        }
        match Self::poll_original(&mut s, cx) {
            Poll::Ready(Ok(Some(NativeOutput::Written(n)))) => Poll::Ready(Ok(n)),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            _ => Poll::Pending,
        }
    }
    fn poll_read_identity(&self, cx: &mut Context<'_>) -> Poll<io::Result<Vec<u8>>> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.original.is_none() {
            if !s.opened || s.closed {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            let file = Arc::clone(&s.file);
            #[cfg(test)]
            let hooks = Arc::clone(&self.hooks);
            Self::start(&mut s, OpKind::Read, move || {
                use std::io::{Read, Seek};
                #[cfg(test)]
                if let Some(gate) = hooks
                    .read
                    .lock()
                    .expect("fixture operation succeeds: poll read identity")
                    .clone()
                {
                    gate.wait();
                }
                let mut file = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let file = file.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
                file.seek(std::io::SeekFrom::Start(0))?;
                let mut value = Vec::with_capacity(33);
                file.take(33).read_to_end(&mut value)?;
                Ok(NativeOutput::Read(value))
            });
        }
        match Self::poll_original(&mut s, cx) {
            Poll::Ready(Ok(Some(NativeOutput::Read(value)))) => Poll::Ready(Ok(value)),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            _ => Poll::Pending,
        }
    }
    fn poll_flush(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match Self::poll_original(&mut s, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(())),
        }
    }
    fn poll_sync(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        std::task::ready!(self.poll_flush(cx))?;
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.synced {
            return Poll::Ready(Ok(()));
        }
        if !s.opened || s.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if s.original.is_none() {
            let file = Arc::clone(&s.file);
            #[cfg(test)]
            let hooks = Arc::clone(&self.hooks);
            Self::start(&mut s, OpKind::Sync, move || {
                #[cfg(test)]
                if let Some(gate) = hooks
                    .sync
                    .lock()
                    .expect("fixture operation succeeds: poll sync")
                    .clone()
                {
                    gate.wait();
                }
                let file = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                file.as_ref().ok_or(io::ErrorKind::BrokenPipe)?.sync_all()?;
                Ok(NativeOutput::Synced)
            });
        }
        match Self::poll_original(&mut s, cx) {
            Poll::Ready(Ok(Some(NativeOutput::Synced))) => Poll::Ready(Ok(())),
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            _ => Poll::Pending,
        }
    }
    async fn storage_identity(
        self: &Arc<Self>,
        root: &str,
        stopped: Option<&AtomicBool>,
    ) -> io::Result<String> {
        use tokio::io::AsyncWriteExt;
        let file = self;
        let demand = || {
            if stopped.is_some_and(|s| s.load(Ordering::Acquire)) {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        demand()?;
        file.start_open(PathBuf::from(root).join(".plurx-storage-id"), true)?;
        let created = std::future::poll_fn(|cx| file.poll_open(cx)).await?;
        demand()?;
        if created {
            let id = uuid::Uuid::new_v4().simple().to_string();
            let mut writer = NativeWriter {
                file: Arc::clone(file),
            };
            writer.write_all(id.as_bytes()).await?;
            demand()?;
            writer.sync_all().await?;
            demand()?;
        }
        let value = std::future::poll_fn(|cx| file.poll_read_identity(cx)).await?;
        demand()?;
        // Actual positive native close precedes publication of this identity.
        let closed = std::future::poll_fn(|cx| file.poll_close(cx)).await;
        if !closed {
            return Err(io::ErrorKind::Other.into());
        }
        if value.len() != 32 || !value.iter().all(u8::is_ascii_hexdigit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DVR storage identity is incomplete or invalid",
            ));
        }
        String::from_utf8(value).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    fn poll_close(&self, cx: &mut Context<'_>) -> Poll<bool> {
        {
            let s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return Poll::Ready(true);
            }
            if s.failure.is_some() || s.close_uncertainty.is_some() {
                return Poll::Ready(false);
            }
            if s.kind == Some(OpKind::Open) {
                drop(s);
                match self.poll_open(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(_) => {}
                }
            }
        }
        let closing = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .kind
            == Some(OpKind::Close);
        if !closing {
            if self.poll_sync(cx).is_pending() {
                return Poll::Pending;
            }
            let mut s = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.failure.is_some() {
                return Poll::Ready(false);
            }
            if !s.opened {
                s.closed = true;
                return Poll::Ready(true);
            }
            // Every operation's F/output/JH has died. The native cell has one
            // reference; the close worker receives that same cell behind latch.
            if Arc::strong_count(&s.file) != 1 {
                return Poll::Pending;
            }
            let file = Arc::clone(&s.file);
            #[cfg(test)]
            let hooks = Arc::clone(&self.hooks);
            Self::start(&mut s, OpKind::Close, move || {
                #[cfg(test)]
                if let Some(gate) = hooks
                    .close
                    .lock()
                    .expect("fixture operation succeeds: poll close")
                    .clone()
                {
                    gate.wait();
                }
                let mut file = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let file = file.take().ok_or(io::ErrorKind::BrokenPipe)?;
                let result = close_original(file);
                #[cfg(test)]
                {
                    hooks.close_calls.fetch_add(1, Ordering::AcqRel);
                    if hooks.fail_close.load(Ordering::Acquire) {
                        if let NativeOutput::Closed { native, .. } = result {
                            return Ok(NativeOutput::Closed {
                                native,
                                error: Some(-1),
                            });
                        }
                    }
                }
                Ok(result)
            });
        }
        let mut s = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match Self::poll_original(&mut s, cx) {
            Poll::Ready(Ok(Some(NativeOutput::Closed { error: None, .. }))) => {
                s.closed = true;
                Poll::Ready(true)
            }
            Poll::Ready(Err(_)) => {
                s.close_uncertainty = Some((0, None));
                Poll::Ready(false)
            }
            _ => Poll::Pending,
        }
    }
}
fn close_original(file: std::fs::File) -> NativeOutput {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        let fd = file.into_raw_fd();
        // SAFETY: one original File, no outstanding native job, close once.
        let rc = unsafe { libc::close(fd) };
        NativeOutput::Closed {
            native: fd as usize,
            error: (rc != 0).then(|| io::Error::last_os_error().raw_os_error().unwrap_or(-1)),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        let handle = file.into_raw_handle();
        // SAFETY: same uniquely owned original native handle, close once.
        let rc = unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
        NativeOutput::Closed {
            native: handle as usize,
            error: (rc == 0).then(|| io::Error::last_os_error().raw_os_error().unwrap_or(-1)),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::mem::forget(file);
        NativeOutput::Closed {
            native: 0,
            error: Some(-1),
        }
    }
}

pub(super) struct NativeWriter {
    file: Arc<NativeFile>,
}
impl tokio::io::AsyncWrite for NativeWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.file.poll_write(cx, bytes)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.file.poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.file.poll_flush(cx)
    }
}
impl SinkWriter for NativeWriter {
    fn sync_all<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
        Box::pin(std::future::poll_fn(move |cx| self.file.poll_sync(cx)))
    }
}

type SqlResult = Result<plurx_core::live_tv_resource::Outcome, plurx_core::error::StoreError>;

// Original Store futures run only after their handles and result cells have
// resident custody. Neither task captures this Entry, the root or the manager.
// A Store error or failed join is ambiguous, even if a later lookup says None.
#[derive(Default)]
struct CaptureSql {
    authority: Option<super::super::resource::CaptureAuthority>,
    claim: OriginalTask<()>,
    claim_result: Arc<Mutex<Option<SqlResult>>>,
    claim_resolved: bool,
    claimed_epoch: Option<i64>,
    proposed_ingest_id: Option<String>,
    new_ingest_epoch: Option<i64>,
    transport: Arc<Mutex<CaptureTransportCustody>>,
    transport_gate: Option<Arc<RwLock<()>>>,
    detach: OriginalTask<()>,
    detach_result: Arc<Mutex<Option<SqlResult>>>,
    detach_started: bool,
    transport_release: Option<OriginalTask<()>>,
    failed: bool,
    #[cfg(test)]
    hooks: Arc<SqlHooks>,
}
#[derive(Default, PartialEq, Eq)]
enum CaptureTransportCustody {
    #[default]
    Pending,
    Worker,
    NeverOpened,
}

#[derive(Clone)]
pub(in crate::live_tv) struct TransportAdmission {
    gate: Arc<RwLock<()>>,
    _pending: Arc<OwnedRwLockReadGuard<()>>,
}

impl TransportAdmission {
    async fn new(gate: Arc<RwLock<()>>) -> Self {
        let pending = Arc::new(Arc::clone(&gate).read_owned().await);
        Self {
            gate,
            _pending: pending,
        }
    }
}

impl CaptureTransportCustody {
    fn take_for_worker(&mut self) -> bool {
        if *self != Self::Pending {
            return false;
        }
        *self = Self::Worker;
        true
    }
}

// A same-channel claimant that has entered Store admission must be able to
// hand the exact ingest to a worker before an earlier claimant closes it.
// Later claims wait until the never-open decision and Store commit complete.
async fn settle_unopened(
    gate: &RwLock<()>,
    custody: &Mutex<CaptureTransportCustody>,
    authority: &super::super::resource::CaptureAuthority,
    ingest_id: &str,
    epoch: Option<i64>,
) {
    if *custody
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        != CaptureTransportCustody::Pending
    {
        return;
    }
    let _exclusive = gate.write().await;
    {
        let mut custody = custody
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *custody != CaptureTransportCustody::Pending {
            return;
        }
        *custody = CaptureTransportCustody::NeverOpened;
    }
    authority.settle_unopened_transport(ingest_id, epoch).await;
}

#[cfg(test)]
enum ViewerReserveFault {
    BeforeStore,
    AfterCommit,
    PanicAfterCommit,
}

struct ViewerOpening {
    id: String,
    worker: plurx_core::live_tv_resource::Worker,
    custody: Arc<Mutex<CaptureTransportCustody>>,
    finished_demand: CancellationToken,
    task: OriginalTask<()>,
}

impl CaptureSql {
    fn start(
        &mut self,
        authority: super::super::resource::CaptureAuthority,
        command: plurx_core::live_tv_resource::Command,
        admission: &TransportAdmission,
    ) -> Result<(), super::LiveTvError> {
        if self.authority.is_some() {
            return Err(super::LiveTvError::Conflict(
                "original capture claim already registered".into(),
            ));
        }
        let plurx_core::live_tv_resource::Command::ClaimCapture { ingest_id, .. } = &command else {
            return Err(super::LiveTvError::Conflict(
                "original capture admission requires a claim".into(),
            ));
        };
        self.proposed_ingest_id = Some(ingest_id.clone());
        self.transport_gate = Some(Arc::clone(&admission.gate));
        let admission = admission.clone();
        self.authority = Some(authority.clone());
        let output = Arc::clone(&self.claim_result);
        #[cfg(test)]
        let hooks = Arc::clone(&self.hooks);
        let (enter, registered) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            if registered.await.is_err() {
                return;
            }
            #[cfg(test)]
            hooks.before_claim.pause().await;
            let result = authority.execute(command).await;
            drop(admission);
            #[cfg(test)]
            hooks.after_claim.pause().await;
            #[cfg(test)]
            let result = hooks.finish_claim(result);
            *output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
        });
        self.claim.install(task);
        let _ = enter.send(());
        Ok(())
    }
    fn take_claim(
        &mut self,
    ) -> Poll<Result<plurx_core::live_tv_resource::Capture, super::LiveTvError>> {
        use plurx_core::live_tv_resource::{Outcome, Record};
        match self.claim.observe() {
            JoinState::Pending => return Poll::Pending,
            JoinState::Unknown => self.failed = true,
            JoinState::Joined => {}
        }
        let mut output = self
            .claim_result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.failed || matches!(&*output, Some(Err(_))) || output.is_none() {
            self.failed = true;
            return Poll::Ready(Err(super::LiveTvError::OwnerUnavailable(
                "original capture SQL result is unresolved".into(),
            )));
        }
        let Some(Ok(outcome)) = output.take() else {
            unreachable!()
        };
        self.claim_resolved = true;
        match outcome {
            Outcome::Record(Record::Capture(c))
                if self
                    .authority
                    .as_ref()
                    .is_some_and(|a| a.worker == c.worker) =>
            {
                self.claimed_epoch = Some(c.epoch);
                // The Store also returns shared or reused capture claims.
                // Only this command's fresh ID proves this entry created it.
                if self.proposed_ingest_id.as_ref() == Some(&c.ingest_id) {
                    self.new_ingest_epoch = Some(c.ingest_epoch);
                }
                Poll::Ready(Ok(c))
            }
            Outcome::Capacity => Poll::Ready(Err(super::LiveTvError::Capacity(
                "the cluster's recording capacity is occupied".into(),
            ))),
            Outcome::Record(Record::Capture(_))
            | Outcome::Fenced
            | Outcome::Absent
            | Outcome::Retired
            | Outcome::Expired
            | Outcome::Conflict => Poll::Ready(Err(super::LiveTvError::CapabilityExpired(
                "the cluster no longer authorizes this Live TV attempt".into(),
            ))),
            _ => {
                self.failed = true;
                Poll::Ready(Err(super::LiveTvError::OwnerUnavailable(
                    "unexpected original capture SQL result".into(),
                )))
            }
        }
    }
    fn settle(&mut self, recording: &str) -> bool {
        use plurx_core::live_tv_resource::{Command, Outcome};
        if self.authority.is_none() {
            return true;
        }
        if !self.claim_resolved {
            // Only called after actual acquisition completion; this is the
            // original unobserved result, never a fresh read or replacement.
            if self.take_claim().is_pending() {
                return false;
            }
        }
        if self.failed {
            return false;
        }
        let Some(epoch) = self.claimed_epoch else {
            return true;
        };
        if !self.detach_started {
            let authority = self
                .authority
                .as_ref()
                .expect("registered original SQL authority")
                .clone();
            if let Some(((id, epoch), gate)) = self
                .proposed_ingest_id
                .clone()
                .zip(self.new_ingest_epoch)
                .zip(self.transport_gate.clone())
            {
                // Writer settlement may be needed to release a local slot a
                // pending same-channel start is waiting on. Keep it separate
                // from waiting for that start's shared admission guard.
                let custody = Arc::clone(&self.transport);
                let authority = authority.clone();
                let release = OriginalTask::default();
                let (enter, registered) = oneshot::channel();
                release.install(tokio::spawn(async move {
                    if registered.await.is_ok() {
                        settle_unopened(&gate, &custody, &authority, &id, Some(epoch)).await;
                    }
                }));
                self.transport_release = Some(release);
                let _ = enter.send(());
            }
            let command = Command::DetachCapture {
                recording_id: recording.to_owned(),
                epoch,
                worker: authority.worker.clone(),
            };
            let output = Arc::clone(&self.detach_result);
            #[cfg(test)]
            let hooks = Arc::clone(&self.hooks);
            let (enter, registered) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                if registered.await.is_err() {
                    return;
                }
                #[cfg(test)]
                hooks.before_detach.pause().await;
                let result = authority.execute(command).await;
                #[cfg(test)]
                hooks.after_detach.pause().await;
                #[cfg(test)]
                let result = hooks.finish_detach(result);
                *output
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
            });
            self.detach.install(task);
            self.detach_started = true;
            let _ = enter.send(());
        }
        if self.detach.observe() != JoinState::Joined {
            return false;
        }
        // Fenced/Absent is a positive transactional result for this exact old
        // worker/epoch. A failed Store call is not replaced or retried here.
        matches!(
            &*self
                .detach_result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some(Ok(Outcome::Applied | Outcome::Absent | Outcome::Fenced))
        )
    }

    fn transport_settled(&self) -> bool {
        self.transport_release
            .as_ref()
            .is_none_or(|release| release.observe() == JoinState::Joined)
    }
}

pub(super) struct CaptureEntry {
    recording: String,
    attempt: i64,
    // The root keeps admission outside this whole original allocation, so
    // every actual child and this Arc/header die before the token releases.
    native: Arc<NativeFile>,
    identity: Arc<NativeFile>,
    sql: Mutex<CaptureSql>,
    pub(super) writer: Arc<OriginalTask<SinkWriterOutcome>>,
    abandoned: AtomicBool,
    stopped: AtomicBool,
    acquisition_done: AtomicBool,
    cancel: tokio_util::sync::CancellationToken,
    writer_installed: AtomicBool,
    closed: AtomicBool,
}
pub(super) struct CaptureLease {
    entry: Arc<CaptureEntry>,
}
impl CaptureLease {
    #[cfg(test)]
    pub(super) async fn claim(
        &self,
        authority: super::super::resource::CaptureAuthority,
        command: plurx_core::live_tv_resource::Command,
    ) -> Result<plurx_core::live_tv_resource::Capture, super::LiveTvError> {
        self.claim_with_admission(
            authority,
            command,
            &TransportAdmission::new(Arc::new(RwLock::new(()))).await,
        )
        .await
    }

    pub(super) async fn claim_with_admission(
        &self,
        authority: super::super::resource::CaptureAuthority,
        command: plurx_core::live_tv_resource::Command,
        admission: &TransportAdmission,
    ) -> Result<plurx_core::live_tv_resource::Capture, super::LiveTvError> {
        if !self.demand_alive()
            || self.entry.acquisition_done.load(Ordering::Acquire)
            || self.entry.closed.load(Ordering::Acquire)
        {
            return Err(super::LiveTvError::OwnerUnavailable(
                "original capture admission is already sealed".into(),
            ));
        }
        self.entry
            .sql
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .start(authority, command, admission)?;
        loop {
            let result = self
                .entry
                .sql
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take_claim();
            if let Poll::Ready(result) = result {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    pub(super) async fn storage_identity(&self, root: &str) -> io::Result<String> {
        self.entry
            .identity
            .storage_identity(root, Some(&self.entry.stopped))
            .await
    }
    pub(super) fn demand_alive(&self) -> bool {
        !self.entry.stopped.load(Ordering::Acquire)
    }
    pub(super) fn cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.entry.cancel.clone()
    }
    pub(super) async fn open(&self, path: PathBuf) -> io::Result<NativeWriter> {
        if !self.demand_alive() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.entry.native.start_open(path, false)?;
        std::future::poll_fn(|cx| self.entry.native.poll_open(cx)).await?;
        if !self.demand_alive() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(NativeWriter {
            file: Arc::clone(&self.entry.native),
        })
    }
    pub(super) fn install_writer(&self, task: JoinHandle<SinkWriterOutcome>) -> bool {
        self.entry.writer.install(task);
        self.entry.writer_installed.store(true, Ordering::Release);
        self.entry.acquisition_done.store(true, Ordering::Release);
        self.demand_alive()
    }
    pub(super) fn settled(&self) -> bool {
        self.entry.closed.load(Ordering::Acquire)
    }
}
impl Drop for CaptureLease {
    fn drop(&mut self) {
        self.entry.acquisition_done.store(true, Ordering::Release);
        self.entry.abandoned.store(true, Ordering::Release);
        self.entry.cancel.cancel();
    }
}

struct CaptureRecord {
    entry: Arc<CaptureEntry>,
    admission: RestartAdmission,
    #[cfg(target_os = "linux")]
    protection: Option<crate::admission::ProtectedPlaybackLane>,
}
impl std::ops::Deref for CaptureRecord {
    type Target = CaptureEntry;
    fn deref(&self) -> &CaptureEntry {
        &self.entry
    }
}

struct TransportOriginal {
    worker: Arc<OriginalTask<Result<(), super::LiveTvError>>>,
    transport: Arc<super::DvrTransport>,
    registry: std::sync::Weak<Mutex<super::super::LiveTvRegistry>>,
    cleanup: OriginalTask<()>,
    cleanup_started: bool,
    #[cfg(target_os = "linux")]
    protection: Option<Arc<plurxd_admission::admission::relay_lifetime::ProtectedOriginalWork>>,
}

pub(crate) struct CaptureOwners {
    entries: Mutex<Vec<CaptureRecord>>,
    transports: Mutex<Vec<TransportOriginal>>,
    viewer_openings: Mutex<Vec<ViewerOpening>>,
    #[cfg(test)]
    viewer_reserve_fault: Mutex<Option<ViewerReserveFault>>,
    channel_admissions: Mutex<HashMap<String, Weak<RwLock<()>>>>,
    finalizers: Mutex<Vec<FinalizerRecord>>,
    stops: Mutex<Vec<String>>,
    sealed: AtomicBool,
    stopping: AtomicBool,
    driver: OriginalTask<()>,
    shutdown_deadline: Mutex<Option<tokio::time::Instant>>,
}
impl CaptureOwners {
    pub(crate) fn new() -> Arc<Self> {
        let root = Arc::new(Self {
            entries: Mutex::new(Vec::with_capacity(CAPTURE_SLOTS)),
            transports: Mutex::new(Vec::with_capacity(TRANSPORT_SLOTS)),
            viewer_openings: Mutex::new(Vec::with_capacity(VIEWER_OPENING_SLOTS)),
            #[cfg(test)]
            viewer_reserve_fault: Mutex::default(),
            channel_admissions: Mutex::new(HashMap::new()),
            finalizers: Mutex::new(Vec::with_capacity(CAPTURE_SLOTS)),
            stops: Mutex::new(Vec::with_capacity(CAPTURE_SLOTS)),
            sealed: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            driver: OriginalTask::default(),
            shutdown_deadline: Mutex::new(None),
        });
        let weak = Arc::downgrade(&root);
        let (enter, registered) = tokio::sync::oneshot::channel();
        let driver = tokio::spawn(async move {
            if registered.await.is_err() {
                return;
            }
            loop {
                let Some(root) = weak.upgrade() else {
                    return;
                };
                root.drive();
                let stop = root.stopping.load(Ordering::Acquire);
                drop(root);
                if stop {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        root.driver.install(driver);
        let _ = enter.send(());
        root
    }
    #[cfg(test)]
    pub(super) fn reserve(
        &self,
        recording: &str,
        attempt: i64,
        admission: RestartAdmission,
    ) -> Result<CaptureLease, super::LiveTvError> {
        self.reserve_original(
            recording,
            attempt,
            admission,
            #[cfg(target_os = "linux")]
            None,
        )
    }

    pub(super) fn reserve_original(
        &self,
        recording: &str,
        attempt: i64,
        admission: RestartAdmission,
        #[cfg(target_os = "linux")] mut protection: Option<crate::admission::ProtectedPlaybackLane>,
    ) -> Result<CaptureLease, super::LiveTvError> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.sealed.load(Ordering::Acquire)
            || entries.len() == CAPTURE_SLOTS
            || self
                .finalizers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|f| f.entry.recording == recording)
            || self
                .stops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|id| id == recording)
            || entries.iter().any(|e| {
                e.recording == recording
                    && (!e.closed.load(Ordering::Acquire)
                        || !e.acquisition_done.load(Ordering::Acquire))
            })
        {
            return Err(super::LiveTvError::Capacity(
                "original recording cleanup still owns capture capacity".into(),
            ));
        }
        let entry = Arc::new(CaptureEntry {
            recording: recording.to_owned(),
            attempt,
            native: Arc::new(NativeFile::new()),
            identity: Arc::new(NativeFile::new()),
            sql: Mutex::new(CaptureSql::default()),
            writer: Arc::new(OriginalTask::default()),
            abandoned: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            acquisition_done: AtomicBool::new(false),
            cancel: tokio_util::sync::CancellationToken::new(),
            writer_installed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        #[cfg(target_os = "linux")]
        if let Some(lane) = protection.as_mut() {
            lane.arm_physical();
        }
        entries.push(CaptureRecord {
            entry: Arc::clone(&entry),
            admission,
            #[cfg(target_os = "linux")]
            protection,
        });
        Ok(CaptureLease { entry })
    }
    pub(super) fn begin_finalization(
        self: &Arc<Self>,
        recording: &str,
        through: i64,
        admission: RestartAdmission,
    ) -> Result<FinalizationFence, super::LiveTvError> {
        self.drive();
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut finalizers = self
            .finalizers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.sealed.load(Ordering::Acquire)
            || finalizers.len() == CAPTURE_SLOTS
            || finalizers.iter().any(|f| f.entry.recording == recording)
            || entries.iter().any(|e| {
                e.recording == recording
                    && (e.attempt > through
                        || !e.closed.load(Ordering::Acquire)
                        || !e.acquisition_done.load(Ordering::Acquire))
            })
        {
            return Err(super::LiveTvError::OwnerUnavailable(
                "original capture file is still settling".into(),
            ));
        }
        let entry = Arc::new(FinalizerEntry {
            recording: recording.to_owned(),
            identity: Arc::new(NativeFile::new()),
            abandoned: AtomicBool::new(false),
        });
        finalizers.push(FinalizerRecord {
            entry: Arc::clone(&entry),
            admission,
        });
        Ok(FinalizationFence { entry })
    }
    pub(super) fn begin_stop(
        self: &Arc<Self>,
        recording: &str,
        through: i64,
    ) -> Result<StopFence, super::LiveTvError> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stops = self
            .stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stops.len() == CAPTURE_SLOTS
            || stops.iter().any(|id| id == recording)
            || entries
                .iter()
                .any(|e| e.recording == recording && e.attempt > through)
        {
            return Err(super::LiveTvError::OwnerUnavailable(
                "original recording admission is still settling".into(),
            ));
        }
        stops.push(recording.to_owned());
        for e in entries
            .iter()
            .filter(|e| e.recording == recording && e.attempt <= through)
        {
            e.stopped.store(true, Ordering::Release);
            e.cancel.cancel();
            if !e.writer_installed.load(Ordering::Acquire) {
                e.abandoned.store(true, Ordering::Release);
            }
        }
        Ok(StopFence {
            root: Arc::clone(self),
            recording: recording.to_owned(),
        })
    }
    pub(super) fn unsettled(&self, recording: &str) -> bool {
        self.drive();
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|e| {
                e.recording == recording
                    && (!e.closed.load(Ordering::Acquire)
                        || !e.acquisition_done.load(Ordering::Acquire))
            })
    }
    pub(super) fn permits_finalization(&self, recording: &str, through: i64) -> bool {
        self.drive();
        !self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|e| {
                e.recording == recording
                    && (e.attempt > through
                        || !e.closed.load(Ordering::Acquire)
                        || !e.acquisition_done.load(Ordering::Acquire))
            })
    }
    pub(in crate::live_tv) async fn transport_admission(
        &self,
        channel: &str,
    ) -> TransportAdmission {
        let gate = {
            let mut channels = self
                .channel_admissions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            channels.retain(|_, gate| gate.strong_count() > 0);
            if let Some(gate) = channels.get(channel).and_then(Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(RwLock::new(()));
                channels.insert(channel.to_owned(), Arc::downgrade(&gate));
                gate
            }
        };
        TransportAdmission::new(gate).await
    }

    pub(in crate::live_tv) fn reserve_viewer_opening(
        &self,
        authority: super::super::resource::CaptureAuthority,
        reserve: plurx_core::live_tv_resource::Reserve,
        admission: &TransportAdmission,
        deadline: tokio::time::Instant,
    ) -> Result<(oneshot::Receiver<SqlResult>, DropGuard), super::LiveTvError> {
        use plurx_core::error::StoreError;
        use plurx_core::live_tv_resource::{Command, Outcome, Record};

        let mut openings = self
            .viewer_openings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only shutdown seals the owners: a viewer start it fences is the same
        // refusal the registry gives once it is closing, not busy capacity.
        if self.sealed.load(Ordering::Acquire) {
            return Err(super::LiveTvError::Conflict(
                "the live-TV start was refused: this node is shutting down".into(),
            ));
        }
        if openings.len() >= VIEWER_OPENING_SLOTS {
            return Err(super::LiveTvError::Capacity(
                "original viewer reservations are still settling".into(),
            ));
        }
        let custody = Arc::new(Mutex::new(CaptureTransportCustody::Pending));
        let finished_demand = CancellationToken::new();
        let id = reserve.ingest_id.clone();
        let worker = reserve.worker.clone();
        let task = OriginalTask::default();
        let (result, observe) = oneshot::channel();
        let (enter, registered) = oneshot::channel();
        let lease = finished_demand.clone().drop_guard();
        let original_custody = Arc::clone(&custody);
        let original_demand = finished_demand.clone();
        let original_id = id.clone();
        let initial_admission = admission.clone();
        let gate = Arc::clone(&admission.gate);
        #[cfg(test)]
        let fault = self
            .viewer_reserve_fault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        task.install(tokio::spawn(async move {
            if registered.await.is_err() {
                return;
            }
            if deadline <= tokio::time::Instant::now() {
                let _ = result.send(Err(StoreError::Task(
                    "original viewer Reserve exceeded its deadline".into(),
                )));
                return;
            }
            let reserve = async {
                #[cfg(test)]
                if matches!(fault, Some(ViewerReserveFault::BeforeStore)) {
                    return Err(StoreError::Task("test Reserve read unavailable".into()));
                }
                let outcome = authority.execute(Command::Reserve(reserve)).await;
                #[cfg(test)]
                if outcome.is_ok() {
                    match fault {
                        Some(ViewerReserveFault::AfterCommit) => {
                            return Err(StoreError::Task("test Reserve reply lost".into()));
                        }
                        Some(ViewerReserveFault::PanicAfterCommit) => {
                            panic!("test Reserve panic after commit");
                        }
                        _ => {}
                    }
                }
                outcome
            };
            // Only this future may submit Reserve. Cancellation, panic or
            // timeout can leave its submitted CAS in flight at the Store.
            let outcome = tokio::select! {
                biased;
                _ = original_demand.cancelled() =>
                    Err(StoreError::Task("original viewer Reserve was cancelled".into())),
                outcome = tokio::time::timeout_at(
                    deadline, AssertUnwindSafe(reserve).catch_unwind()
                ) => match outcome {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(_)) => Err(StoreError::Task("original viewer Reserve panicked".into())),
                    Err(_) => Err(StoreError::Task(
                        "original viewer Reserve exceeded its deadline".into(),
                    )),
                },
            };
            drop(initial_admission);
            let epoch = match &outcome {
                Ok(Outcome::Record(Record::Start(start)))
                    if start.ingest_id.as_ref() == Some(&original_id)
                        && start.worker.as_ref() == Some(&authority.worker) =>
                {
                    Some(start.epoch)
                }
                _ => None,
            };
            let may_have_reserved = epoch.is_some() || outcome.is_err();
            let _ = result.send(outcome);
            if may_have_reserved {
                original_demand.cancelled().await;
                settle_unopened(&gate, &original_custody, &authority, &original_id, epoch).await;
            }
        }));
        openings.push(ViewerOpening {
            id,
            worker,
            custody,
            finished_demand,
            task,
        });
        let _ = enter.send(());
        Ok((observe, lease))
    }

    /// Called with the exact Store ingest before renewal or any poll of its
    /// HTTP body. Serialize the handoff with the creating capture's cleanup.
    /// If cleanup has already removed its entry, Release committed first and
    /// the worker's subsequent exact Renew will fail.
    pub(super) fn take_transport_custody(
        &self,
        ingest: &plurx_core::live_tv_resource::Ingest,
    ) -> bool {
        {
            let viewers = self
                .viewer_openings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(viewer) = viewers
                .iter()
                .find(|viewer| viewer.id == ingest.id && viewer.worker == ingest.worker)
            {
                return viewer
                    .custody
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take_for_worker();
            }
        }
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in entries.iter() {
            let sql = entry
                .sql
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if sql.proposed_ingest_id.as_ref() == Some(&ingest.id)
                && sql
                    .authority
                    .as_ref()
                    .is_some_and(|a| a.worker == ingest.worker)
            {
                return sql
                    .transport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take_for_worker();
            }
        }
        true
    }

    pub(super) fn reserve_transport(
        &self,
        transport: &Arc<super::DvrTransport>,
        registry: &Arc<Mutex<super::super::LiveTvRegistry>>,
        #[cfg(target_os = "linux")] protection: Option<
            Arc<plurxd_admission::admission::relay_lifetime::ProtectedOriginalWork>,
        >,
    ) -> Result<Arc<OriginalTask<Result<(), super::LiveTvError>>>, super::LiveTvError> {
        let mut cells = self
            .transports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.sealed.load(Ordering::Acquire) || cells.len() == TRANSPORT_SLOTS {
            return Err(super::LiveTvError::Capacity(
                "original tuner tasks are still closing".into(),
            ));
        }
        let cell = Arc::new(OriginalTask::default());
        #[cfg(target_os = "linux")]
        if let Some(lane) = protection.as_ref() {
            lane.track_original(true);
        }
        cells.push(TransportOriginal {
            worker: Arc::clone(&cell),
            transport: Arc::clone(transport),
            registry: Arc::downgrade(registry),
            cleanup: OriginalTask::default(),
            cleanup_started: false,
            #[cfg(target_os = "linux")]
            protection,
        });
        Ok(cell)
    }
    fn drive(&self) {
        self.viewer_openings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|opening| opening.task.observe() != JoinState::Joined);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for e in entries.iter() {
            // Observe acquisition completion BEFORE writer publication. Its
            // release store follows installation, so true cannot be combined
            // with an earlier stale "no writer" observation.
            let acquisition_done = e.acquisition_done.load(Ordering::Acquire);
            let writer = if e.writer_installed.load(Ordering::Acquire) {
                e.writer.observe()
            } else if acquisition_done && e.abandoned.load(Ordering::Acquire) {
                JoinState::Joined
            } else {
                JoinState::Pending
            };
            if writer == JoinState::Joined {
                let identity = std::future::poll_fn(|cx| e.identity.poll_close(cx)).now_or_never();
                let native = std::future::poll_fn(|cx| e.native.poll_close(cx)).now_or_never();
                if identity == Some(true)
                    && native == Some(true)
                    && acquisition_done
                    && e.sql
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .settle(&e.recording)
                {
                    e.closed.store(true, Ordering::Release);
                }
            }
        }
        // The SAME admission stays outside Entry until its actual payload,
        // strong aliases and Arc/header allocation have been destroyed.
        let mut index = 0;
        while index < entries.len() {
            let e = &entries[index];
            let exclusive = Arc::strong_count(&e.entry) == 1
                && Arc::weak_count(&e.entry) == 0
                && Arc::strong_count(&e.native) == 1
                && Arc::weak_count(&e.native) == 0
                && Arc::strong_count(&e.identity) == 1
                && Arc::weak_count(&e.identity) == 0
                && Arc::strong_count(&e.writer) == 1
                && Arc::weak_count(&e.writer) == 0;
            let writer_destroyed = !e.writer_installed.load(Ordering::Acquire)
                || e.writer.observe() == JoinState::Joined;
            if e.closed.load(Ordering::Acquire)
                && e.acquisition_done.load(Ordering::Acquire)
                && exclusive
                && writer_destroyed
                && e.sql
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .transport_settled()
            {
                let CaptureRecord {
                    entry,
                    admission,
                    #[cfg(target_os = "linux")]
                    protection,
                } = entries.swap_remove(index);
                match Arc::try_unwrap(entry) {
                    Ok(entry) => {
                        drop(entry);
                        drop(admission);
                        #[cfg(target_os = "linux")]
                        if let Some(lane) = protection {
                            lane.known_finished();
                        }
                    }
                    Err(entry) => entries.push(CaptureRecord {
                        entry,
                        admission,
                        #[cfg(target_os = "linux")]
                        protection,
                    }),
                }
            } else {
                index += 1;
            }
        }
        let mut finalizers = self
            .finalizers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut index = 0;
        while index < finalizers.len() {
            let f = &finalizers[index].entry;
            let closed = f.abandoned.load(Ordering::Acquire)
                && std::future::poll_fn(|cx| f.identity.poll_close(cx)).now_or_never()
                    == Some(true);
            if closed
                && Arc::strong_count(f) == 1
                && Arc::weak_count(f) == 0
                && Arc::strong_count(&f.identity) == 1
                && Arc::weak_count(&f.identity) == 0
            {
                let FinalizerRecord { entry, admission } = finalizers.swap_remove(index);
                match Arc::try_unwrap(entry) {
                    Ok(entry) => {
                        drop(entry);
                        drop(admission);
                    }
                    Err(entry) => finalizers.push(FinalizerRecord { entry, admission }),
                }
            } else {
                index += 1;
            }
        }
        drop(finalizers);
        let mut transports = self
            .transports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for row in transports.iter_mut() {
            if row.worker.observe() == JoinState::Joined && !row.cleanup_started {
                let registry = row.registry.clone();
                let transport = Arc::clone(&row.transport);
                let (enter, registered) = tokio::sync::oneshot::channel();
                let task = tokio::spawn(async move {
                    if registered.await.is_ok() {
                        loop {
                            super::close_transport_original(
                                registry.clone(),
                                Arc::clone(&transport),
                            )
                            .await;
                            if transport.is_closed() {
                                break;
                            }
                            // Same original cleanup F and original native work;
                            // an observer deadline is not task/native renewal.
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                });
                row.cleanup.install(task);
                row.cleanup_started = true;
                let _ = enter.send(());
            }
        }
        transports.retain_mut(|row| {
            let finished = row.worker.retired.load(Ordering::Acquire)
                && row.transport.is_closed()
                && row.cleanup_started
                && row.cleanup.observe() == JoinState::Joined;
            #[cfg(target_os = "linux")]
            if finished {
                if let Some(lane) = row.protection.take() {
                    lane.track_original(false);
                }
            }
            !finished
        });
    }
    pub(crate) fn seal(&self, deadline: tokio::time::Instant) {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Install the first deadline under the SAME seal lock. A concurrent
        // later observer cannot replace the original continuous deadline.
        self.shutdown_deadline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(deadline);
        {
            let viewers = self
                .viewer_openings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.sealed.store(true, Ordering::Release);
            for viewer in viewers.iter() {
                viewer.finished_demand.cancel();
            }
        }
        for e in entries.iter() {
            e.stopped.store(true, Ordering::Release);
            e.cancel.cancel();
            if !e.writer_installed.load(Ordering::Acquire) {
                e.abandoned.store(true, Ordering::Release);
            }
        }
    }
    pub(crate) async fn shutdown(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<(), super::LiveTvError> {
        self.seal(deadline);
        let deadline = *self
            .shutdown_deadline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(deadline);
        loop {
            self.drive();
            // Drop each guard before acquiring another; admission and finalizer
            // installation otherwise use entries -> finalizers order.
            let entries_empty = {
                self.entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            };
            let finalizers_empty = {
                self.finalizers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            };
            let transports_empty = {
                self.transports
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            };
            let stops_empty = {
                self.stops
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            };
            let viewers_empty = self
                .viewer_openings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty();
            let empty = entries_empty
                && finalizers_empty
                && transports_empty
                && stops_empty
                && viewers_empty;
            if empty {
                self.stopping.store(true, Ordering::Release);
                if self.driver.observe() == JoinState::Joined {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(super::LiveTvError::StreamFailed(
                    "original recording or tuner work remains owned".into(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
impl Drop for CaptureOwners {
    fn drop(&mut self) {
        // The bookkeeping driver holds only a weak reference between ticks.
        // It cannot drive this ledger after the last owner goes away. Abort
        // it and drop its join handle so it releases its runtime.
        let driver = self
            .driver
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(task) = driver.original.take() {
            task.abort();
        }

        // Preserve the ACTUAL original File/operation/task/admission graph if
        // lifecycle authority disappears. No detached-handle or marker refund.
        let entries = self
            .entries
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !entries.is_empty() {
            std::mem::forget(std::mem::take(entries));
        }
        let finalizers = self
            .finalizers
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !finalizers.is_empty() {
            std::mem::forget(std::mem::take(finalizers));
        }
        let viewers = self
            .viewer_openings
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !viewers.is_empty() {
            std::mem::forget(std::mem::take(viewers));
        }
        let tasks = self
            .transports
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !tasks.is_empty() {
            std::mem::forget(std::mem::take(tasks));
        }
    }
}

struct FinalizerEntry {
    recording: String,
    identity: Arc<NativeFile>,
    abandoned: AtomicBool,
}
struct FinalizerRecord {
    entry: Arc<FinalizerEntry>,
    admission: RestartAdmission,
}
pub(super) struct FinalizationFence {
    entry: Arc<FinalizerEntry>,
}
impl FinalizationFence {
    pub(super) async fn storage_identity(&self, root: &str) -> io::Result<String> {
        self.entry.identity.storage_identity(root, None).await
    }
}
impl Drop for FinalizationFence {
    fn drop(&mut self) {
        self.entry.abandoned.store(true, Ordering::Release);
    }
}
pub(super) struct StopFence {
    root: Arc<CaptureOwners>,
    recording: String,
}
impl Drop for StopFence {
    fn drop(&mut self) {
        self.root
            .stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id| id != &self.recording);
    }
}
#[cfg(test)]
#[derive(Default)]
struct NativeHooks {
    after_open: Mutex<Option<Arc<BlockingGate>>>,
    write: Mutex<Option<Arc<BlockingGate>>>,
    read: Mutex<Option<Arc<BlockingGate>>>,
    sync: Mutex<Option<Arc<BlockingGate>>>,
    close: Mutex<Option<Arc<BlockingGate>>>,
    panic_after_open: AtomicBool,
    fail_close: AtomicBool,
    close_calls: std::sync::atomic::AtomicUsize,
}
#[cfg(test)]
#[derive(Default)]
struct BlockingGate {
    entered: AtomicBool,
    released: Mutex<bool>,
    changed: std::sync::Condvar,
}
#[cfg(test)]
impl BlockingGate {
    fn wait(&self) {
        self.entered.store(true, Ordering::Release);
        let mut released = self
            .released
            .lock()
            .expect("fixture operation succeeds: wait");
        while !*released {
            released = self
                .changed
                .wait(released)
                .expect("fixture operation succeeds: wait");
        }
    }
    fn release(&self) {
        *self
            .released
            .lock()
            .expect("fixture operation succeeds: release") = true;
        self.changed.notify_all();
    }
    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.entered.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("original native operation entered");
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
#[derive(Default)]
struct SqlPause {
    enabled: AtomicBool,
    entered: AtomicBool,
    release: tokio::sync::Notify,
}
#[cfg(test)]
impl SqlPause {
    async fn pause(&self) {
        if self.enabled.load(Ordering::Acquire) {
            self.entered.store(true, Ordering::Release);
            self.release.notified().await;
        }
    }
    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.entered.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("original SQL operation entered");
    }
}
#[cfg(test)]
#[derive(Default)]
struct SqlHooks {
    before_claim: SqlPause,
    after_claim: SqlPause,
    before_detach: SqlPause,
    after_detach: SqlPause,
    panic_claim: AtomicBool,
    fail_claim: AtomicBool,
    panic_detach: AtomicBool,
    fail_detach: AtomicBool,
}
#[cfg(test)]
impl SqlHooks {
    fn finish_claim(&self, result: SqlResult) -> SqlResult {
        assert!(
            !self.panic_claim.load(Ordering::Acquire),
            "fixture original claim panic after real Store commit"
        );
        if self.fail_claim.load(Ordering::Acquire) {
            Err(plurx_core::error::StoreError::Task(
                "fixture ambiguous original claim result after real commit".into(),
            ))
        } else {
            result
        }
    }
    fn finish_detach(&self, result: SqlResult) -> SqlResult {
        assert!(
            !self.panic_detach.load(Ordering::Acquire),
            "fixture original detach panic after real Store commit"
        );
        if self.fail_detach.load(Ordering::Acquire) {
            Err(plurx_core::error::StoreError::Task(
                "fixture ambiguous original detach result after real commit".into(),
            ))
        } else {
            result
        }
    }
}

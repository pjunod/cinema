//! Daemon-private, descriptor-bound AVIO input for producer byte service.
//! A URL names one random loopback capability, never an arbitrary path. All
//! ranges and demuxer inputs share one physical read budget and held object.
use crate::source_budget::{self, SourceBudget};
use crate::source_custody::{SourceCustody, SourceObserver, SourceRequest};
use crate::source_fence::{self, SourceFence};
use axum::{
    body::Body,
    extract::{connect_info::Connected, ConnectInfo, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    serve::{IncomingStream, Listener},
    Router,
};
use plurx_core::store::background_jobs_resources::SourceServiceGrant;
use plurx_core::store::background_jobs_resources::{BackgroundSourceOwner, ForegroundSourcePolicy};
use plurx_core::store::Store;
#[cfg(any(target_os = "macos", test))]
pub(crate) use plurxd_base::source_input::SourceInputRangeReader;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;
const SOURCE_WINDOW_MAX: usize = 4 * 1024 * 1024;
const SOURCE_WINDOW_CONTROL: usize = 256 * 1024;
/// Children that read one input at the same time at different offsets: a
/// processed window's helper and its encoder.
const SOURCE_SEQUENTIAL_READERS: usize = 2;
/// Each such reader's window. Together they stay within one
/// [`SOURCE_WINDOW_MAX`], the most any input buffers.
const SOURCE_READER_WINDOW: usize = SOURCE_WINDOW_MAX / SOURCE_SEQUENTIAL_READERS;
const SOURCE_HTTP_CHUNK: usize = 256 * 1024;
// One physical input can be shared by both split demuxer arms. Keep a
// separate limit for connection tasks since idle sockets hold no body slots.
const SOURCE_HTTP_CONNECTIONS: usize = 32;
const SOURCE_HTTP_BACKLOG: u32 = 32;
/// Send buffer of an input with bounded read-ahead. A loopback socket grows
/// its own to several MiB, all of it read and charged before the child asks.
const SOURCE_BOUNDED_SEND_BUFFER: usize = 256 * 1024;
/// The child's half of the same bound. Linux grows a loopback receive buffer
/// to 6 MiB, and a child too busy to read leaves it full: 2.4 to 6.4 MB
/// charged and dropped at each seek, against 0.5 to 0.9 MB with this. The
/// server cannot size its peer's buffer, so the child asks for it.
const BOUNDED_INPUT_OPTIONS: [&str; 2] = ["-recv_buffer_size", "262144"];

/// Put the child's half of [`SourceInput::bound_read_ahead`] before each
/// input of an FFmpeg argv whose inputs all read a bounded source.
pub(crate) fn bound_child_read_ahead<T>(args: &mut Vec<T>)
where
    T: AsRef<std::ffi::OsStr> + From<&'static str>,
{
    let inputs: Vec<usize> = (0..args.len())
        .filter(|&index| args[index].as_ref() == "-i")
        .collect();
    for index in inputs.into_iter().rev() {
        args.splice(index..index, BOUNDED_INPUT_OPTIONS.map(T::from));
    }
}

struct BoundedSourceListener {
    listener: TcpListener,
    sockets: Arc<Semaphore>,
    bounded_read_ahead: Arc<std::sync::atomic::AtomicBool>,
}

impl BoundedSourceListener {
    fn bind(connection_limit: usize) -> io::Result<Self> {
        let socket = TcpSocket::new_v4()?;
        socket.bind((Ipv4Addr::LOCALHOST, 0).into())?;
        Ok(Self {
            listener: socket.listen(SOURCE_HTTP_BACKLOG)?,
            sockets: Arc::new(Semaphore::new(connection_limit)),
            bounded_read_ahead: Arc::default(),
        })
    }
}

impl Listener for BoundedSourceListener {
    type Io = AcceptedSourceSocket;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // Reserve before accepting, so excess connections stay in the
        // socket backlog without creating HTTP tasks or per-connection state.
        let slot = Arc::clone(&self.sockets)
            .acquire_owned()
            .await
            .expect("Source socket semaphore is never closed");
        let (socket, peer) = Listener::accept(&mut self.listener).await;
        if self
            .bounded_read_ahead
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            if let Err(error) =
                socket2::SockRef::from(&socket).set_send_buffer_size(SOURCE_BOUNDED_SEND_BUFFER)
            {
                tracing::warn!(%error, "source input send buffer stays unbounded");
            }
        }
        (
            AcceptedSourceSocket {
                socket,
                _slot: slot,
            },
            peer,
        )
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

#[derive(Clone)]
struct SourcePeer(SocketAddr);

impl Connected<IncomingStream<'_, BoundedSourceListener>> for SourcePeer {
    fn connect_info(stream: IncomingStream<'_, BoundedSourceListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

struct AcceptedSourceSocket {
    socket: TcpStream,
    _slot: OwnedSemaphorePermit,
}

impl AsyncRead for AcceptedSourceSocket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_read(cx, buffer)
    }
}

impl AsyncWrite for AcceptedSourceSocket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write(cx, bytes)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write_vectored(cx, buffers)
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}

#[derive(Clone)]
struct SourceHttpState {
    source: Arc<InputState>,
    response_frames: Arc<tokio::sync::Semaphore>,
}

struct SourceResponseFrame {
    bytes: Vec<u8>,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

impl AsRef<[u8]> for SourceResponseFrame {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// Reads one input's sealed ceiling after the input itself has moved into its
/// child's custody. It cannot reset or extend the ceiling.
pub(crate) struct SealedReadCeiling(Arc<std::sync::atomic::AtomicBool>);
impl SealedReadCeiling {
    /// Whether a read was refused because the ceiling was spent.
    pub(crate) fn refused_read(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(test)]
    pub(crate) fn fixture(refused: bool) -> Self {
        Self(Arc::new(refused.into()))
    }
}

/// Whether a read served from one input failed, asked after the input itself
/// has moved into its child's custody.
pub(crate) struct ServedReads(Arc<std::sync::atomic::AtomicBool>);
impl ServedReads {
    /// See [`SourceInput::source_read_failed`].
    pub(crate) fn failed(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// One-way allowance for ONE already-authorized primary Input operation.
/// This token cannot reset a census ceiling or address any other Input URL.
#[derive(Clone)]
pub(crate) struct SourceSeekBootstrap(Arc<SourceSeekBootstrapState>);
struct SourceSeekBootstrapState {
    bytes: u64,
    verified: std::sync::atomic::AtomicBool,
    refused_read: std::sync::atomic::AtomicBool,
}
impl SourceSeekBootstrap {
    #[cfg(test)]
    pub(crate) fn is_verified(&self) -> bool {
        self.0.verified.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn refused_read(&self) -> bool {
        self.0
            .refused_read
            .load(std::sync::atomic::Ordering::SeqCst)
            && !self.0.verified.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn verified_landing(&self) {
        self.0
            .verified
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
pub(crate) trait SourceInputByteBudget: Send + Sync {
    fn allowance(
        &self,
        max: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>;
    fn revalidate_read(
        &self,
        size: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>
    {
        Box::pin(async move { Ok(size) })
    }
}

/// Reads the current accepted rendition purpose. A new parent can attach to
/// the same immutable rendition while one producer generation is alive.
pub(crate) type SourceRequired = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync,
>;

/// Build the companion's allocator after its exact custody token is known.
type CompanionBudgetFactory =
    fn(Arc<dyn Store>, BackgroundSourceOwner, CancellationToken) -> Arc<dyn SourceBudget>;

struct CompanionReadBudget {
    budget: Arc<dyn SourceBudget>,
    observer: SourceObserver,
    required: SourceRequired,
    required_published: std::sync::atomic::AtomicBool,
    last_allowance_required: std::sync::atomic::AtomicBool,
}
impl SourceInputByteBudget for CompanionReadBudget {
    fn allowance(
        &self,
        max: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>
    {
        Box::pin(async move {
            loop {
                if (self.required)().await {
                    if !self
                        .required_published
                        .load(std::sync::atomic::Ordering::Acquire)
                    {
                        self.observer
                            .declare_rolling_policy()
                            .await
                            .map_err(std::io::Error::other)?;
                        self.observer
                            .refill()
                            .await
                            .map_err(std::io::Error::other)?;
                        self.required_published
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    self.last_allowance_required
                        .store(true, std::sync::atomic::Ordering::Release);
                    return Ok(max);
                }
                self.required_published
                    .store(false, std::sync::atomic::Ordering::Release);
                // This existing finite foreground class publishes the same
                // domain grant used by background source-service allocation.
                // The optional reader cannot consume its foreground half.
                self.observer
                    .companion_service()
                    .await
                    .map_err(std::io::Error::other)?;
                tokio::select! {
                    result = self.budget.allowance(max.min(SOURCE_WINDOW_CONTROL)) => {
                        let allowance = result.map_err(std::io::Error::other)?;
                        self.last_allowance_required.store(false, std::sync::atomic::Ordering::Release);
                        return Ok(allowance);
                    },
                    () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {},
                }
            }
        })
    }
    fn revalidate_read(
        &self,
        size: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<usize>> + Send + '_>>
    {
        Box::pin(async move {
            if (self.required)().await {
                if !self
                    .required_published
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    self.observer
                        .declare_rolling_policy()
                        .await
                        .map_err(std::io::Error::other)?;
                    self.observer
                        .refill()
                        .await
                        .map_err(std::io::Error::other)?;
                    self.required_published
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                return Ok(size);
            }
            self.required_published
                .store(false, std::sync::atomic::Ordering::Release);
            self.observer
                .companion_service()
                .await
                .map_err(std::io::Error::other)?;
            if self
                .last_allowance_required
                .load(std::sync::atomic::Ordering::Acquire)
            {
                self.budget
                    .allowance(size.min(SOURCE_WINDOW_CONTROL))
                    .await
                    .map_err(std::io::Error::other)
            } else {
                Ok(size.min(SOURCE_WINDOW_CONTROL))
            }
        })
    }
}

/// Publish the observer for the exact generation and return its retirement guard.
pub(crate) trait SourcePublication: Sync {
    fn publish_source_observer(
        &self,
        epoch: u64,
        observer: SourceObserver,
    ) -> (
        Box<dyn SourcePublicationGuard>,
        impl std::future::Future<Output = Result<(), String>> + Send + 'static,
    );
}

#[cfg(target_os = "linux")]
pub(crate) type RepublishedObserver = (
    Box<dyn SourcePublicationGuard>,
    futures_util::future::BoxFuture<'static, Result<(), String>>,
);

pub(crate) trait SourcePublicationGuard: Send + Sync {
    #[cfg(target_os = "linux")]
    fn republish(&self, observer: SourceObserver) -> Option<RepublishedObserver>;
}

pub struct SourceInput {
    observer_publication: Option<Box<dyn SourcePublicationGuard>>,
    url: String,
    bounded_read_ahead: Arc<std::sync::atomic::AtomicBool>,
    broker: Arc<std::sync::Mutex<Option<plurx_core::process::source_lifetime::BrokerRegistration>>>,
    state: Arc<InputState>,
    close: tokio_util::sync::CancellationToken,
    server: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// A second process reading this input beside the producer. See
    /// [`SourceInput::own_reader`].
    reader: std::sync::Mutex<Option<Box<dyn Send>>>,
}
/// Foreground custody held until this Input's descriptor reads join.
enum InputCustody {
    Owned(Box<SourceCustody>),
    Lent(Arc<SourceCustody>),
}
struct InputState {
    source: std::sync::Mutex<Option<SourceFence>>,
    custody: std::sync::Mutex<Option<InputCustody>>,
    observer: Option<SourceObserver>,
    purpose_budget: Option<Arc<dyn SourceInputByteBudget>>,
    background_budget: Option<Arc<dyn SourceBudget>>,
    pause: Option<plurx_core::process::bounded::SourcePauseController>,
    budget: tokio::sync::Mutex<ByteBudget>,
    close: tokio_util::sync::CancellationToken,
    read_slot: Arc<tokio::sync::Semaphore>,
    len: u64,
    mime: &'static str,
    window_bytes: std::sync::atomic::AtomicUsize,
    /// Each sequential reader keeps its own window. See
    /// [`SourceInput::share_between_sequential_readers`].
    reader_windows: std::sync::atomic::AtomicBool,
    /// Immutable issued-read ceiling for a dedicated bounded census input.
    read_ceiling: std::sync::atomic::AtomicU64,
    seek_bootstrap: std::sync::OnceLock<Arc<SourceSeekBootstrapState>>,
    source_bytes: std::sync::atomic::AtomicU64,
    cache_hits: std::sync::atomic::AtomicU64,
    cached_bytes: std::sync::atomic::AtomicUsize,
    /// A served read failed (EIO, a changed source, a revoked budget). The
    /// consumer saw truncated input, so what it concluded is not a verdict
    /// on the file.
    read_failed: Arc<std::sync::atomic::AtomicBool>,
    /// The failure was the storage itself: `read_at` returned an error (EIO)
    /// or the object ended early. Unlike a revoked budget, an exhausted pause
    /// or a closed service, retrying the same bytes may fail the same way.
    physical_read_failed: std::sync::atomic::AtomicBool,
    /// A read was refused because the input's sealed read ceiling was spent.
    /// The same reads of the same file spend it the same way.
    read_ceiling_exhausted: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    read_gate: Option<Arc<tests::ReadGate>>,
}
impl InputState {
    fn check_output_authority(&self) -> std::io::Result<()> {
        if self.close.is_cancelled() {
            return Err(std::io::Error::other("source input closed"));
        }
        if self
            .observer
            .as_ref()
            .is_some_and(|observer| !observer.has_authority())
        {
            return Err(std::io::Error::other("source authority lost"));
        }
        Ok(())
    }

    /// Record a storage-side failure. `input_body` still sets `read_failed`
    /// when the error reaches the consumer; this only classifies it.
    fn mark_physical_read_failure(&self) {
        self.physical_read_failed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct ByteBudget {
    /// Conservative issued bytes; never reset or refunded across seeks.
    operation_used: u64,
    grant: Option<SourceServiceGrant>,
    used: u64,
    /// Bytes issued from the observer's startup burst; never refunded.
    startup_used: u64,
    /// Only the first is used unless the input keeps reader windows.
    windows: [ReadWindow; SOURCE_SEQUENTIAL_READERS],
    /// Orders window use, so a seek replaces the one idle longest.
    window_uses: u64,
}
impl ByteBudget {
    fn buffered(&self) -> usize {
        self.windows.iter().map(|window| window.bytes.len()).sum()
    }
}
#[derive(Default)]
struct ReadWindow {
    next: u64,
    bytes: Vec<u8>,
    cursor: usize,
    last_use: u64,
    /// What the read was allowed, before its range or a grant clipped it.
    allowed: usize,
}
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct SourceInputObservation {
    pub(crate) window_bytes: usize,
    pub(crate) source_bytes: u64,
    pub(crate) cache_hits: u64,
    pub(crate) cached_bytes: usize,
}
impl SourceInput {
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn range_reader(&self) -> SourceInputRangeReader {
        SourceInputRangeReader::new(self.url.clone(), self.state.len, self.close.clone())
    }

    pub async fn open(request: SourceRequest, attempt: impl ToString) -> Result<Self, String> {
        Self::open_purposed(request, attempt, None, None).await
    }

    pub(crate) async fn open_versioned(
        request: SourceRequest,
        attempt: impl ToString,
        expected_version: Option<&str>,
    ) -> Result<Self, String> {
        Self::open_purposed(request, attempt, expected_version, None).await
    }
    pub(crate) async fn open_companion(
        request: SourceRequest,
        attempt: impl ToString,
        store: Arc<dyn Store>,
        required: SourceRequired,
        make_budget: CompanionBudgetFactory,
    ) -> Result<Self, String> {
        Self::open_purposed(request, attempt, None, Some((store, required, make_budget))).await
    }
    async fn open_purposed(
        request: SourceRequest,
        attempt: impl ToString,
        expected_version: Option<&str>,
        companion: Option<(Arc<dyn Store>, SourceRequired, CompanionBudgetFactory)>,
    ) -> Result<Self, String> {
        let source =
            source_fence::open_source_playback_fence(request.file(), expected_version).await?;
        let len = plurx_core::media_io::fstat(&source.handle)
            .map_err(|error| error.to_string())?
            .len();
        let mime = crate::source_input::file_range::file_content_type(&request.file().path);
        let custody = request
            .clone()
            .object_version(source.object_version())
            .register(attempt)
            .await?;
        let observer = custody.observer();
        observer.mediate_reads();
        let close = tokio_util::sync::CancellationToken::new();
        let mut initial_required = false;
        let purpose_budget: Option<Arc<dyn SourceInputByteBudget>> =
            if let Some((store, required, make_budget)) = companion {
                let token = custody.token();
                if token.owner.policy != ForegroundSourcePolicy::Companion {
                    return Err("companion source owner has the wrong purpose".into());
                }
                initial_required = (required)().await;
                let budget = make_budget(
                    store,
                    BackgroundSourceOwner::Companion {
                        token: Box::new(token),
                    },
                    close.clone(),
                );
                Some(Arc::new(CompanionReadBudget {
                    budget,
                    observer: observer.clone(),
                    required,
                    required_published: std::sync::atomic::AtomicBool::new(initial_required),
                    last_allowance_required: std::sync::atomic::AtomicBool::new(initial_required),
                }))
            } else {
                None
            };
        if purpose_budget.is_some() {
            if initial_required {
                observer.declare_rolling_policy().await?;
                observer.refill().await?;
            } else {
                // Publish the finite optional service class before the bridge
                // is visible. Its own startup must not block a peer.
                observer.companion_service().await?;
            }
        }
        let state = Arc::new(InputState {
            source: std::sync::Mutex::new(Some(source)),
            custody: std::sync::Mutex::new(Some(InputCustody::Owned(Box::new(custody)))),
            observer: Some(observer),
            purpose_budget,
            background_budget: None,
            pause: None,
            budget: tokio::sync::Mutex::new(ByteBudget::default()),
            read_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            close: close.clone(),
            len,
            mime,
            window_bytes: std::sync::atomic::AtomicUsize::new(SOURCE_WINDOW_MAX),
            reader_windows: std::sync::atomic::AtomicBool::new(false),
            read_ceiling: std::sync::atomic::AtomicU64::new(u64::MAX),
            seek_bootstrap: std::sync::OnceLock::new(),
            source_bytes: std::sync::atomic::AtomicU64::new(0),
            cache_hits: std::sync::atomic::AtomicU64::new(0),
            read_failed: Arc::default(),
            physical_read_failed: std::sync::atomic::AtomicBool::new(false),
            read_ceiling_exhausted: Arc::default(),
            cached_bytes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            read_gate: None,
        });
        Self::launch(state)
    }
    pub async fn open_current_held(
        handle: &std::fs::File,
        attempt: &str,
    ) -> Result<Option<Self>, String> {
        let foreground = crate::source_custody::current_request();
        let background = source_budget::current();
        if foreground.is_none() && background.is_none() {
            return Ok(None);
        }
        let source = SourceFence::clone_current_held(handle)?;
        if let Some(budget) = background {
            return Self::open_background_held(source, "application/octet-stream", budget)
                .await
                .map(Some);
        }
        let request = foreground.expect("source request observed above");
        Self::open_held_with_request(source, "application/octet-stream", request, attempt)
            .await
            .map(Some)
    }
    pub(crate) async fn open_foreground_held(
        request: SourceRequest,
        source: SourceFence,
        attempt: impl ToString,
    ) -> Result<Self, String> {
        let mime = crate::source_input::file_range::file_content_type(&request.file().path);
        Self::open_held_with_request(source, mime, request, attempt).await
    }
    async fn open_held_with_request(
        source: SourceFence,
        mime: &'static str,
        request: SourceRequest,
        attempt: impl ToString,
    ) -> Result<Self, String> {
        let len = plurx_core::media_io::fstat(&source.handle)
            .map_err(|error| error.to_string())?
            .len();
        let custody = request
            .object_version(source.object_version())
            .register(attempt)
            .await?;
        Self::open_held_with_custody(source, mime, len, InputCustody::Owned(Box::new(custody)))
            .await
    }
    /// Open a foreground Input under a custody its owner registered and keeps,
    /// for an owner that reads one held object through several Inputs one
    /// after the other and is charged for one read. Closing this Input joins
    /// its reads and keeps the custody; the owner hands it on or releases it.
    pub async fn open_foreground_lent(
        custody: &Arc<SourceCustody>,
        source: crate::fragment_index_cluster::SourceFence,
        path: &std::path::Path,
    ) -> Result<Self, String> {
        let len = Self::custody_holds(custody, &source)?;
        Self::open_held_with_custody(
            source,
            crate::source_input::file_range::file_content_type(path),
            len,
            InputCustody::Lent(Arc::clone(custody)),
        )
        .await
    }
    /// Open a foreground Input that takes over a custody its owner
    /// registered, so the owner's last Input releases it as any Input does.
    pub async fn open_foreground_with_custody(
        custody: SourceCustody,
        source: crate::fragment_index_cluster::SourceFence,
        path: &std::path::Path,
    ) -> Result<Self, String> {
        let len = Self::custody_holds(&custody, &source)?;
        Self::open_held_with_custody(
            source,
            crate::source_input::file_range::file_content_type(path),
            len,
            InputCustody::Owned(Box::new(custody)),
        )
        .await
    }
    /// A custody covers only the object it was registered for, and only
    /// while it still has the source domain's authority.
    fn custody_holds(
        custody: &SourceCustody,
        source: &crate::fragment_index_cluster::SourceFence,
    ) -> Result<u64, String> {
        use sha2::{Digest, Sha256};
        if custody.token().owner.source_generation
            != hex::encode(Sha256::digest(source.object_version().as_bytes()))
        {
            return Err("source custody covers another object".into());
        }
        if !custody.observer().has_authority() {
            return Err("source authority lost".into());
        }
        plurx_core::media_io::fstat(&source.handle)
            .map(|metadata| metadata.len())
            .map_err(|error| error.to_string())
    }
    async fn open_held_with_custody(
        source: crate::fragment_index_cluster::SourceFence,
        mime: &'static str,
        len: u64,
        custody: InputCustody,
    ) -> Result<Self, String> {
        let observer = match &custody {
            InputCustody::Owned(custody) => custody.observer(),
            InputCustody::Lent(custody) => custody.observer(),
        };
        observer.mediate_reads();
        let state = Arc::new(InputState {
            source: std::sync::Mutex::new(Some(source)),
            custody: std::sync::Mutex::new(Some(custody)),
            observer: Some(observer),
            purpose_budget: None,
            background_budget: None,
            pause: None,
            budget: tokio::sync::Mutex::new(ByteBudget::default()),
            close: tokio_util::sync::CancellationToken::new(),
            read_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            len,
            mime,
            window_bytes: std::sync::atomic::AtomicUsize::new(SOURCE_WINDOW_MAX),
            reader_windows: std::sync::atomic::AtomicBool::new(false),
            read_ceiling: std::sync::atomic::AtomicU64::new(u64::MAX),
            seek_bootstrap: std::sync::OnceLock::new(),
            source_bytes: std::sync::atomic::AtomicU64::new(0),
            cache_hits: std::sync::atomic::AtomicU64::new(0),
            read_failed: Arc::default(),
            physical_read_failed: std::sync::atomic::AtomicBool::new(false),
            read_ceiling_exhausted: Arc::default(),
            cached_bytes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            read_gate: None,
        });
        Self::launch(state)
    }
    pub(crate) async fn open_background(
        file: &plurx_core::domain::MediaFile,
        budget: Arc<dyn SourceBudget>,
    ) -> Result<Self, String> {
        let source = source_fence::open_source_fence(file, None).await?;
        Self::open_background_held(
            source,
            crate::source_input::file_range::file_content_type(&file.path),
            budget,
        )
        .await
    }
    /// A held background Input over `bytes`, for tests in this crate and in
    /// the crates that use its `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn qualification_fixture(bytes: &[u8]) -> (Self, std::fs::File) {
        use std::io::Write;
        struct Unlimited;
        #[async_trait::async_trait]
        impl SourceBudget for Unlimited {
            async fn allowance(&self, max: usize) -> Result<usize, String> {
                Ok(max)
            }
        }
        let mut file = tempfile::tempfile().expect("source file");
        file.write_all(bytes).expect("source bytes");
        file.sync_all().expect("source sync");
        let source = SourceFence::clone_current_held(&file).expect("held source");
        let input =
            Self::open_background_held(source, "application/octet-stream", Arc::new(Unlimited))
                .await
                .expect("input bridge");
        (input, file)
    }
    /// `budget` is the replicated background read budget for every durable
    /// background owner. The shared-start qualifier alone passes an
    /// in-memory budget bound to its node-local background turn.
    pub async fn open_background_held(
        source: SourceFence,
        mime: &'static str,
        budget: Arc<dyn SourceBudget>,
    ) -> Result<Self, String> {
        if !source.unchanged().await {
            return Err("held source changed before input bridge".into());
        }
        let len = plurx_core::media_io::fstat(&source.handle)
            .map_err(|error| error.to_string())?
            .len();
        let state = Arc::new(InputState {
            source: std::sync::Mutex::new(Some(source)),
            custody: std::sync::Mutex::new(None),
            observer: None,
            purpose_budget: None,
            background_budget: Some(budget),
            pause: plurx_core::process::bounded::source_pause_controller(),
            budget: tokio::sync::Mutex::new(ByteBudget::default()),
            close: tokio_util::sync::CancellationToken::new(),
            read_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            len,
            mime,
            window_bytes: std::sync::atomic::AtomicUsize::new(SOURCE_WINDOW_MAX),
            reader_windows: std::sync::atomic::AtomicBool::new(false),
            read_ceiling: std::sync::atomic::AtomicU64::new(u64::MAX),
            seek_bootstrap: std::sync::OnceLock::new(),
            source_bytes: std::sync::atomic::AtomicU64::new(0),
            cache_hits: std::sync::atomic::AtomicU64::new(0),
            read_failed: Arc::default(),
            physical_read_failed: std::sync::atomic::AtomicBool::new(false),
            read_ceiling_exhausted: Arc::default(),
            cached_bytes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            read_gate: None,
        });
        Self::launch(state)
    }
    fn launch(state: Arc<InputState>) -> Result<Self, String> {
        let listener = BoundedSourceListener::bind(SOURCE_HTTP_CONNECTIONS)
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let bounded_read_ahead = Arc::clone(&listener.bounded_read_ahead);
        let route = format!("/{}", uuid::Uuid::new_v4().simple());
        let url = format!("http://{address}{route}");
        let broker = Arc::new(std::sync::Mutex::new(Some(
            plurx_core::process::source_lifetime::register_broker(&url)
                .map_err(|error| error.to_string())?,
        )));
        let router = Router::new()
            .route(&route, any(serve_input))
            .with_state(SourceHttpState {
                source: Arc::clone(&state),
                response_frames: Arc::new(tokio::sync::Semaphore::new(
                    SOURCE_WINDOW_MAX / SOURCE_HTTP_CHUNK,
                )),
            });
        let close = state.close.clone();
        if let Some(observer) = state.observer.clone() {
            let source_close = close.clone();
            let authority_broker = Arc::clone(&broker);
            tokio::spawn(async move {
                tokio::select! {
                    ()=source_close.cancelled()=>{},
                    ()=observer.authority_lost()=>{
                        drop(authority_broker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
                        source_close.cancel();
                    },
                }
            });
        }
        let shutdown = close.clone();
        let server_broker = Arc::clone(&broker);
        let shutdown_broker = Arc::clone(&broker);
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SourcePeer>(),
            )
            .with_graceful_shutdown(async move {
                shutdown.cancelled().await;
                drop(
                    shutdown_broker
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                );
            })
            .await;
            drop(
                server_broker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take(),
            );
        });
        Ok(Self {
            observer_publication: None,
            url,
            broker,
            bounded_read_ahead,
            state,
            close,
            server: std::sync::Mutex::new(Some(server)),
            reader: std::sync::Mutex::new(None),
        })
    }
    /// Finite renderer ranges must not acquire a sequential window beyond
    /// one transport chunk; their exact HTTP Range length remains the bound.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn without_prefetch(self) -> Self {
        self.limit_to_transport_chunk();
        self
    }

    /// The object render's demuxer reads this source beside the producer,
    /// so, as for a producer with two demuxers, no sequential window grows
    /// past one transport chunk.
    pub(crate) fn share_with_object_render(&self) {
        self.limit_to_transport_chunk();
    }

    /// Keep `reader`, whose drop stops a process that reads this input over
    /// its own connection, until the input closes. Closing waits for every
    /// open connection, and a reader blocked on its output never closes its
    /// own, so the input has to be what stops it.
    pub(crate) fn own_reader(&self, reader: Box<dyn Send>) {
        *self.reader.lock().expect("source input reader") = Some(reader);
    }

    /// Two children stream this source at once from different offsets, as a
    /// processed window's helper and encoder do. Each keeps its own window, so
    /// alternating reads do not discard each other's bytes. A new position
    /// reads one transport chunk, and each read that continues from it doubles,
    /// up to [`SOURCE_READER_WINDOW`]: a response body is filled ahead of its
    /// child, so a large second read would be lost at every seek.
    ///
    /// One transport chunk per read is too little here. On busy network
    /// storage a read waits about as long for 256 KiB as for 4 MiB, so once
    /// the film is no longer in the page cache such a reader gets a fraction
    /// of its neighbours' throughput and the window misses its deadline.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn share_between_sequential_readers(self) -> Self {
        self.state
            .window_bytes
            .store(SOURCE_READER_WINDOW, std::sync::atomic::Ordering::SeqCst);
        self.state
            .reader_windows
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self
    }

    fn limit_to_transport_chunk(&self) {
        self.state
            .window_bytes
            .store(SOURCE_HTTP_CHUNK, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn vod_producer_args(
        &self,
        args: &[String],
        source: &std::path::Path,
        original_descriptors: &[i32],
    ) -> Vec<String> {
        let args = source_args(args, source, original_descriptors, Some(self.url()));
        // Independent demuxers can alternate header, index and media reads on
        // this one source. A seek discards the shared window, but its issued
        // bytes still count against the startup burst and the transfer grant.
        if args
            .windows(2)
            .filter(|pair| pair[0] == "-i" && pair[1] == self.url())
            .count()
            > 1
        {
            self.limit_to_transport_chunk();
        }
        args
    }
    /// Internal qualification control; no host tuning or Developer switch.
    /// Set before passing the URL to a child. Both candidates remain bounded.
    #[cfg_attr(not(test), allow(dead_code))]
    /// A ceiling belongs to this input's unique URL for its complete lifetime.
    /// There is deliberately no reset/remove API: late census requests cannot
    /// acquire the allowance of a later primary-input operation.
    pub(crate) fn seal_seek_bootstrap_limit(
        &self,
        bytes: u64,
    ) -> Result<SourceSeekBootstrap, String> {
        if bytes == 0 || bytes == u64::MAX {
            return Err("source seek bootstrap ceiling invalid".into());
        }
        let budget = self
            .state
            .budget
            .try_lock()
            .map_err(|_| "source input already reading".to_owned())?;
        if budget.operation_used != 0
            || self
                .state
                .read_ceiling
                .load(std::sync::atomic::Ordering::SeqCst)
                != u64::MAX
        {
            return Err("source seek bootstrap is not a fresh primary operation".into());
        }
        let state = Arc::new(SourceSeekBootstrapState {
            bytes,
            verified: std::sync::atomic::AtomicBool::new(false),
            refused_read: std::sync::atomic::AtomicBool::new(false),
        });
        self.state
            .seek_bootstrap
            .set(Arc::clone(&state))
            .map_err(|_| "source seek bootstrap already sealed".to_owned())?;
        Ok(SourceSeekBootstrap(state))
    }
    /// Keep what is read ahead of the child small: one transport chunk per
    /// window, and a bounded send buffer on each later connection. Every
    /// issued byte is charged, so on an input with a small sealed ceiling the
    /// megabytes a socket would buffer past a seek can spend it before the
    /// child has its first packet. Set before passing the URL to a child,
    /// whose argv takes the other half from [`bound_child_read_ahead`].
    pub(crate) fn bound_read_ahead(&self) {
        self.limit_to_transport_chunk();
        self.bounded_read_ahead
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn has_bounded_read_ahead(&self) -> bool {
        self.bounded_read_ahead
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn seal_read_ceiling(&self, bytes: u64) -> Result<SealedReadCeiling, String> {
        if bytes == 0 {
            return Err("source census byte ceiling is empty".into());
        }
        {
            let budget = self
                .state
                .budget
                .try_lock()
                .map_err(|_| "source input already reading".to_owned())?;
            if budget.operation_used != 0 {
                return Err("source input already read".into());
            }
            self.state
                .read_ceiling
                .compare_exchange(
                    u64::MAX,
                    bytes,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .map_err(|_| "source input ceiling already sealed".to_owned())?;
        }
        Ok(SealedReadCeiling(Arc::clone(
            &self.state.read_ceiling_exhausted,
        )))
    }

    /// Qualification control only: the production read window is fixed.
    #[cfg(test)]
    pub(crate) fn with_read_window(self, bytes: usize) -> Result<Self, String> {
        if !(SOURCE_WINDOW_CONTROL..=SOURCE_WINDOW_MAX).contains(&bytes) {
            return Err("source read window outside qualification bounds".into());
        }
        self.state
            .window_bytes
            .store(bytes, std::sync::atomic::Ordering::SeqCst);
        Ok(self)
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn observation(&self) -> SourceInputObservation {
        SourceInputObservation {
            window_bytes: self
                .state
                .window_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
            source_bytes: self
                .state
                .source_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
            cache_hits: self
                .state
                .cache_hits
                .load(std::sync::atomic::Ordering::SeqCst),
            cached_bytes: self
                .state
                .cached_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
        }
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    /// Byte length of the held source this input serves.
    pub(crate) fn source_len(&self) -> u64 {
        self.state.len
    }
    #[cfg(unix)]
    pub(crate) fn source_object_version(&self) -> Option<String> {
        // The fence's lock is held across each positioned read of the source
        // (`read_source`), so on a hung mount it is held for as long as the
        // mount is hung. Wait for it off the scheduler, like the fstat after.
        plurx_core::media_io::in_place(|| {
            let state = self.state.source.lock().expect("source input fence");
            let source = state
                .as_ref()
                .filter(|source| source.unchanged_in_place())?;
            Some(source.object_version().to_owned())
        })
    }
    /// Whether any read this input served to its consumer failed.
    pub(crate) fn source_read_failed(&self) -> bool {
        self.state
            .read_failed
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    /// The same answer, for a caller that gives the input away.
    pub(crate) fn served_reads(&self) -> ServedReads {
        ServedReads(Arc::clone(&self.state.read_failed))
    }
    /// Whether a failed read was the storage itself (see `physical_read_failed`).
    pub(crate) fn source_physical_read_failed(&self) -> bool {
        self.state
            .physical_read_failed
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Whether a read was refused at the input's sealed read ceiling.
    pub(crate) fn source_read_ceiling_exhausted(&self) -> bool {
        self.state
            .read_ceiling_exhausted
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Publish only for this physical input's lifetime. A cached rendition may
    /// retain telemetry intent after retirement, but cannot retain this handle.
    pub(crate) async fn publish_source_observer(
        &mut self,
        owners: &impl SourcePublication,
        epoch: u64,
    ) -> Result<(), String> {
        let Some(observer) = self.foreground_observer() else {
            return Ok(());
        };
        let (publication, update) = owners.publish_source_observer(epoch, observer);
        self.observer_publication = Some(publication);
        update.await
    }
    /// Take over `previous`'s observer publication: publish this input's
    /// observer for the same rendition and generation epoch, held for this
    /// input's lifetime. Returns the policy update to await, or `None` when
    /// either input has no foreground observer or `previous` published none.
    #[cfg(target_os = "linux")]
    pub(crate) fn adopt_observer_publication(
        &mut self,
        previous: &SourceInput,
    ) -> Option<impl std::future::Future<Output = Result<(), String>> + Send + 'static> {
        let observer = self.foreground_observer()?;
        let (publication, update) = previous
            .observer_publication
            .as_ref()?
            .republish(observer)?;
        self.observer_publication = Some(publication);
        Some(update)
    }
    pub(crate) fn has_background_budget(&self, expected: Arc<dyn SourceBudget>) -> bool {
        self.state
            .background_budget
            .as_ref()
            .is_some_and(|budget| Arc::ptr_eq(budget, &expected))
    }

    pub(crate) fn foreground_observer(&self) -> Option<SourceObserver> {
        self.state.observer.clone()
    }
    pub(crate) fn observer(&self) -> SourceObserver {
        self.state
            .observer
            .as_ref()
            .expect("foreground source observer")
            .clone()
    }
    fn revoke_broker(&self) {
        let registration = self
            .broker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(registration);
    }

    /// Join actual source reads, then close the held capability before a
    /// background caller returns its job/resource claim.
    pub async fn close_and_wait(mut self) -> std::io::Result<()> {
        drop(self.observer_publication.take());
        self.revoke_broker();
        self.close.cancel();
        let lent = matches!(
            *self.state.custody.lock().expect("source custody"),
            Some(InputCustody::Lent(_))
        );
        if let Some(observer) = self.state.observer.as_ref().filter(|_| !lent) {
            observer.mark_cleanup_pending();
        }
        // Before the server: it waits for this reader's connection.
        drop(self.reader.lock().expect("source input reader").take());
        let server = { self.server.lock().expect("source input server").take() };
        if let Some(server) = server {
            if let Err(error) = server.await {
                tracing::warn!(%error,"source input listener owner ended; joining descriptor reads");
            }
        }
        let result = async {
            let permit = Arc::clone(&self.state.read_slot)
                .acquire_owned()
                .await
                .map_err(std::io::Error::other)?;
            let state = Arc::clone(&self.state);
            plurx_core::media_io::blocking(move || {
                let _permit = permit;
                drop(state.source.lock().expect("source input").take());
                drop(state.custody.lock().expect("source custody").take());
            })
            .await
            .map_err(std::io::Error::other)
        }
        .await;
        if let Err(error) = &result {
            if let Some(keeper) = plurx_core::process::bounded::original_keeper() {
                keeper.retain_uncertainty(
                    plurx_core::process::bounded::OriginalWorkUncertainty::RuntimeUnavailable,
                );
            }
            tracing::warn!(%error, "original source input closure remains uncertain");
        }
        result
    }
    pub fn cleanup_pending(mut self) {
        drop(self.observer_publication.take());
        self.revoke_broker();
        self.close.cancel();
        if let Some(custody) = self.state.custody.lock().expect("source custody").as_ref() {
            match custody {
                InputCustody::Owned(custody) => custody.cleanup_pending(),
                InputCustody::Lent(custody) => custody.cleanup_pending(),
            }
        }
    }
}
impl Drop for SourceInput {
    fn drop(&mut self) {
        drop(self.observer_publication.take());
        self.revoke_broker();
        self.close.cancel();
    }
}

async fn serve_input(
    State(http): State<SourceHttpState>,
    ConnectInfo(SourcePeer(peer)): ConnectInfo<SourcePeer>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let state = &http.source;
    if !peer.ip().is_loopback() || state.close.is_cancelled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    use crate::source_input::file_range::FileRangePlan;
    let plan = crate::source_input::file_range::plan_file_range(&headers, &method, state.len);
    let (status, fields) =
        crate::source_input::file_range::file_range_head(plan, state.len, state.mime);
    let source_len = state.len;
    let body = match plan {
        FileRangePlan::Unsatisfiable => Body::empty(),
        _ if method == Method::HEAD => Body::empty(),
        FileRangePlan::Partial { start, end } => input_body(http, start, end - start + 1),
        FileRangePlan::Full => input_body(http, 0, source_len),
    };
    let mut response = (status, body).into_response();
    for (name, value) in fields {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}
fn input_body(http: SourceHttpState, offset: u64, remaining: u64) -> Body {
    let stream = futures_util::stream::try_unfold(
        (http, offset, remaining),
        |(http, offset, remaining)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            // Pay for a full transport chunk before allocating or reading
            // it. Hyper and its consumers may retain or clone the Bytes
            // after the body has advanced, so the frame carries the permit.
            let frame = async {
                let slot = tokio::select! {
                    biased;
                    () = http.source.close.cancelled() => {
                        return Err(std::io::Error::other("source input closed"));
                    }
                    slot = Arc::clone(&http.response_frames).acquire_owned() => {
                        slot.map_err(std::io::Error::other)?
                    }
                };
                let bytes = read_source(&http.source, offset, remaining).await?;
                Ok(SourceResponseFrame { bytes, _slot: slot })
            }
            .await
            .inspect_err(|_| {
                http.source
                    .read_failed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            })?;
            let count = frame.bytes.len() as u64;
            Ok(Some((
                bytes::Bytes::from_owner(frame),
                (http, offset + count, remaining - count),
            )))
        },
    );
    Body::from_stream(stream)
}
async fn read_source(
    state: &Arc<InputState>,
    offset: u64,
    remaining: u64,
) -> std::io::Result<Vec<u8>> {
    let requested_at = std::time::Instant::now();
    let mut budget = tokio::select! {biased;
        ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
        budget=state.budget.lock()=>budget,
    };
    let budget_locked_at = std::time::Instant::now();
    state.check_output_authority()?;
    let reader_windows = state
        .reader_windows
        .load(std::sync::atomic::Ordering::SeqCst);
    let window_count = if reader_windows {
        SOURCE_SEQUENTIAL_READERS
    } else {
        1
    };
    // A window belongs to whoever continues from its end, read or not.
    let continued = budget.windows[..window_count]
        .iter()
        .position(|window| window.last_use > 0 && window.next == offset);
    budget.window_uses += 1;
    let this_use = budget.window_uses;
    if let Some(index) = continued.filter(|&index| {
        let window = &budget.windows[index];
        window.cursor < window.bytes.len()
    }) {
        let source = Arc::clone(state);
        let permit = tokio::select! {
            biased;
            () = state.close.cancelled() => return Err(std::io::Error::other("source input closed")),
            permit = Arc::clone(&state.read_slot).acquire_owned() => permit.map_err(std::io::Error::other)?,
        };
        let valid = plurx_core::media_io::blocking(move || {
            let _permit = permit;
            source
                .source
                .lock()
                .expect("source input")
                .as_ref()
                .is_some_and(|source| source.unchanged_in_place())
        })
        .await
        .map_err(std::io::Error::other)?;
        if !valid {
            return Err(std::io::Error::other("source input changed"));
        }
        state.check_output_authority()?;
        let count = (remaining.min(SOURCE_HTTP_CHUNK as u64) as usize)
            .min(budget.windows[index].bytes.len() - budget.windows[index].cursor);
        let window = &mut budget.windows[index];
        let bytes = window.bytes[window.cursor..window.cursor + count].to_vec();
        window.cursor += count;
        window.next += count as u64;
        window.last_use = this_use;
        state
            .cache_hits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return Ok(bytes);
    }
    // A seek invalidates the window idle longest. Reuse its allocation for the
    // next actual read, so an input never buffers more than four MiB.
    let index = continued.unwrap_or_else(|| {
        (0..window_count)
            .min_by_key(|&index| budget.windows[index].last_use)
            .unwrap_or(0)
    });
    let ReadWindow {
        bytes: mut window,
        allowed,
        ..
    } = std::mem::take(&mut budget.windows[index]);
    window.clear();
    state
        .cached_bytes
        .store(budget.buffered(), std::sync::atomic::Ordering::SeqCst);
    let window_bytes = state.window_bytes.load(std::sync::atomic::Ordering::SeqCst);
    let window_bytes = match (reader_windows, continued) {
        (false, _) => window_bytes,
        (true, None) => SOURCE_HTTP_CHUNK,
        (true, Some(_)) => (2 * allowed).min(window_bytes),
    };
    let seek_bootstrap = state
        .seek_bootstrap
        .get()
        .filter(|bootstrap| !bootstrap.verified.load(std::sync::atomic::Ordering::SeqCst));
    let seek_ceiling = seek_bootstrap.map_or(u64::MAX, |bootstrap| bootstrap.bytes);
    let wanted = remaining
        .min(state.len.saturating_sub(offset))
        .min(window_bytes as u64)
        .min(
            state
                .read_ceiling
                .load(std::sync::atomic::Ordering::SeqCst)
                .min(seek_ceiling)
                .saturating_sub(budget.operation_used),
        );
    if wanted == 0 {
        if let Some(bootstrap) = seek_bootstrap.filter(|limit| budget.operation_used >= limit.bytes)
        {
            bootstrap
                .refused_read
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if state
            .read_ceiling
            .load(std::sync::atomic::Ordering::SeqCst)
            .saturating_sub(budget.operation_used)
            == 0
        {
            state
                .read_ceiling_exhausted
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        return Err(std::io::Error::other(
            "source census byte ceiling exhausted",
        ));
    }
    let observer = state.observer.as_ref();
    if observer.is_some_and(|observer| !observer.has_authority()) {
        return Err(std::io::Error::other("source authority lost"));
    }
    let mut paced_to_grant_expiry = false;
    // A new transfer input reads its startup burst at source speed before the
    // epoch grant paces it, the same burst-then-hold shape as rolling input.
    // An unverified seek landing keeps its small control windows: a burst
    // window is discarded by the seek and would spend the bounded bootstrap
    // allowance before the landing is proven.
    let startup_burst_left = observer
        .filter(|_| seek_ceiling == u64::MAX)
        .filter(|observer| !observer.rolling_policy())
        .map_or(0, |observer| {
            observer
                .startup_burst_bytes()
                .saturating_sub(budget.startup_used)
        });
    let allowance_started_at = std::time::Instant::now();
    let allowance = if let Some(allocator) = state.purpose_budget.as_ref() {
        tokio::select! {biased;
            ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
            allowance=allocator.allowance(wanted as usize)=>allowance? as u64,
        }
    } else if let Some(observer) = observer {
        if !observer.rolling_policy() && budget.grant.is_none() && observer.has_completed_read() {
            budget.grant = Some(
                observer
                    .transfer_epoch()
                    .await
                    .map_err(std::io::Error::other)?,
            );
        }
        if !observer.rolling_policy() {
            if let Some(grant) = &budget.grant {
                let now = source_fence::unix_ms();
                let spent = startup_burst_left == 0 && budget.used >= grant.foreground_bytes;
                if spent && now < grant.expires_at_ms {
                    paced_to_grant_expiry = true;
                    observer.idle().await.map_err(std::io::Error::other)?;
                    tokio::select! {biased;
                        ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
                        ()=observer.policy_changed()=>{},
                        ()=tokio::time::sleep(std::time::Duration::from_millis((grant.expires_at_ms-now) as u64))=>{},
                    }
                }
                // A burst that outlives its epoch renews the grant too. It
                // spends none of it, but without a published grant background
                // work on this source is refused instead of sharing it.
                if !observer.rolling_policy()
                    && (spent || source_fence::unix_ms() >= grant.expires_at_ms)
                {
                    observer.refill().await.map_err(std::io::Error::other)?;
                    budget.grant = Some(
                        observer
                            .transfer_epoch()
                            .await
                            .map_err(std::io::Error::other)?,
                    );
                    budget.used = 0;
                }
            }
        }
        if observer.rolling_policy() {
            wanted
        } else if startup_burst_left > 0 {
            startup_burst_left
        } else {
            budget
                .grant
                .as_ref()
                .map_or(SOURCE_WINDOW_CONTROL as u64, |grant| {
                    grant.foreground_bytes.saturating_sub(budget.used)
                })
        }
    } else {
        let allocator = state
            .background_budget
            .as_ref()
            .ok_or_else(|| std::io::Error::other("source budget missing"))?;
        tokio::select! {biased;
            ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
            allowance=allocator.allowance(wanted as usize)=>allowance.map_err(std::io::Error::other)? as u64,
        }
    };
    let allowance_ready_at = std::time::Instant::now();
    let size = wanted.min(allowance) as usize;
    if size == 0 {
        return Err(std::io::Error::other(
            "source service returned an empty allowance",
        ));
    }
    // Reserve the entire issued window before handing it to a blocking
    // worker. Cancelled/short reads receive no refund and cannot reset an
    // epoch by abandoning their HTTP waiter.
    if startup_burst_left > 0 {
        budget.startup_used = budget.startup_used.saturating_add(size as u64);
    } else {
        budget.used = budget.used.saturating_add(size as u64);
    }
    budget.operation_used = budget
        .operation_used
        .checked_add(size as u64)
        .ok_or_else(|| std::io::Error::other("source issued-byte counter overflow"))?;
    if let Some(observer) = observer {
        tokio::select! {biased;
            ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
            allowed=observer.reads_allowed()=>allowed.map_err(std::io::Error::other)?,
        }
    }
    let slot_requested_at = std::time::Instant::now();
    let read_permit = tokio::select! {biased;
        ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
        permit=Arc::clone(&state.read_slot).acquire_owned()=>permit.map_err(std::io::Error::other)?,
    };
    let slot_acquired_at = std::time::Instant::now();
    // Recheck closure after acquiring the actual read slot. No new work may
    // start after close_and_wait has joined and closed the held descriptor.
    if state.close.is_cancelled() {
        return Err(std::io::Error::other("source input closed"));
    }
    if observer.is_some_and(|observer| !observer.has_authority()) {
        return Err(std::io::Error::other("source authority lost"));
    }
    if let Some(observer) = observer {
        tokio::select! {biased;
            ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
            allowed=observer.reads_allowed()=>allowed.map_err(std::io::Error::other)?,
        }
    }
    let pause_requested_at = std::time::Instant::now();
    let pause_guard = match &state.pause {
        Some(pause) => Some(pause.enlist(&state.close).await?),
        None => None,
    };
    let read_state = Arc::clone(state);
    let pause_enlisted_at = std::time::Instant::now();
    let activity = if let Some(observer) = observer {
        loop {
            if let Some(activity) = observer.try_active_read() {
                break Some(activity);
            }
            tokio::select! {biased;
                ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
                allowed=observer.reads_allowed()=>allowed.map_err(std::io::Error::other)?,
            }
        }
    } else {
        None
    };
    let admitted_at = std::time::Instant::now();
    let job = tokio::task::spawn_blocking(move || {
        let activity = activity;
        let _pause_guard = pause_guard;
        #[cfg(test)]
        if let Some(gate) = &read_state.read_gate {
            gate.park()?;
        }
        // The accepted quality can change while this read waits for its
        // source slot or worker. Revalidate immediately before read_at.
        let size = if let Some(allocator) = read_state.purpose_budget.as_ref() {
            tokio::runtime::Handle::current().block_on(allocator.revalidate_read(size))?
        } else {
            size
        };
        if size == 0 || read_state.close.is_cancelled() {
            return Err(std::io::Error::other("source purpose or input closed"));
        }
        // The media slot covers the source lock, fence checks and reads only.
        // The revalidation above waits on grants and the store; holding a
        // slot through it would let healthy waits pin every media slot.
        let _media = tokio::runtime::Handle::current().block_on(plurx_core::media_io::slot());
        let mut source = read_state.source.lock().expect("source input");
        let source = source
            .as_mut()
            .ok_or_else(|| std::io::Error::other("source input closed"))?;
        if !source.unchanged_in_place() {
            return Err(std::io::Error::other("source input changed"));
        }
        // Exactly this much: growth by doubling would exceed the input's bound.
        window.reserve_exact(size);
        window.resize(size, 0);
        let read_started_at = std::time::Instant::now();
        let mut count = 0;
        while count < size {
            #[cfg(unix)]
            let read = {
                use std::os::unix::fs::FileExt;
                source
                    .handle
                    .read_at(&mut window[count..], offset + count as u64)
                    .inspect_err(|_| read_state.mark_physical_read_failure())?
            };
            #[cfg(windows)]
            let read = {
                use std::os::windows::fs::FileExt;
                source
                    .handle
                    .seek_read(&mut window[count..], offset + count as u64)
                    .inspect_err(|_| read_state.mark_physical_read_failure())?
            };
            if read == 0 {
                break;
            }
            count += read;
        }
        let read_elapsed = read_started_at.elapsed();
        read_state
            .source_bytes
            .fetch_add(count as u64, std::sync::atomic::Ordering::SeqCst);
        if !source.unchanged_in_place() {
            return Err(std::io::Error::other("source input changed"));
        }
        if count > 0 {
            if let Some(activity) = &activity {
                activity.completed();
            }
        }
        window.truncate(count);
        Ok::<_, std::io::Error>((window, read_permit, read_elapsed))
    });
    let (bytes, _read_permit, read_elapsed) = tokio::select! {biased;
        ()=state.close.cancelled()=>return Err(std::io::Error::other("source input closed")),
        result=job=>result.map_err(std::io::Error::other)??,
    };
    if bytes.is_empty() {
        state.mark_physical_read_failure();
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "source input truncated",
        ));
    }
    // One event per issued source window separates the source's own read
    // time from the budget, grant and admission waits ahead of it.
    tracing::debug!(
        target: "plurxd::source_input",
        offset,
        bytes = bytes.len(),
        budget_lock_ms = budget_locked_at.duration_since(requested_at).as_millis() as u64,
        allowance_ms = allowance_ready_at.duration_since(allowance_started_at).as_millis() as u64,
        paced_to_grant_expiry,
        startup_burst = startup_burst_left > 0,
        admission_ms = admitted_at.duration_since(allowance_ready_at).as_millis() as u64,
        allowed_ms = slot_requested_at.duration_since(allowance_ready_at).as_millis() as u64,
        read_slot_ms = slot_acquired_at.duration_since(slot_requested_at).as_millis() as u64,
        reallowed_ms = pause_requested_at.duration_since(slot_acquired_at).as_millis() as u64,
        pause_ms = pause_enlisted_at.duration_since(pause_requested_at).as_millis() as u64,
        active_ms = admitted_at.duration_since(pause_enlisted_at).as_millis() as u64,
        read_ms = read_elapsed.as_millis() as u64,
        total_ms = requested_at.elapsed().as_millis() as u64,
        "source window read"
    );
    if let Some(observer) = observer {
        if !observer.rolling_policy() && budget.grant.is_none() {
            budget.grant = Some(
                observer
                    .transfer_epoch()
                    .await
                    .map_err(std::io::Error::other)?,
            );
        }
    }
    state.check_output_authority()?;
    let count = (remaining.min(SOURCE_HTTP_CHUNK as u64) as usize).min(bytes.len());
    let output = bytes[..count].to_vec();
    budget.windows[index] = ReadWindow {
        next: offset + count as u64,
        bytes,
        cursor: count,
        last_use: this_use,
        allowed: window_bytes,
    };
    state
        .cached_bytes
        .store(budget.buffered(), std::sync::atomic::Ordering::SeqCst);
    Ok(output)
}

pub use plurxd_base::source_input::{file_range, source_args};

#[cfg(test)]
#[path = "source_input/tests.rs"]
mod tests;

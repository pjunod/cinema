//! Direct pinned HTTP/1 peer connection. No redirects, proxy, DNS, or generic URLs.
use axum::{
    body::Body,
    http::{header, HeaderValue, Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use plurx_core::{
    secrets::Secret,
    sharing::SourceId,
    sharing::{canonical_uuid, Endpoint, SharingIdentity},
    sharing_catalogue::{
        CataloguePeerBatch, CataloguePeerPage, MetadataBatch, MAX_CURSOR_BYTES, MAX_PAGE_SIZE,
    },
    sharing_tls::{dial_numeric_peer, PinnedEgress},
};
use serde::{de::DeserializeOwned, Deserialize};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use uuid::Uuid;

#[path = "sharing_playback_client.rs"]
mod playback;
pub use playback::{
    CleanupPeerConnection, SharedVodStatus, SourceEndReceipt, SourcePeerDirect, SourcePeerLineage,
    SourcePeerResource, SourcePeerSession, SourceStatusReceipt,
};

#[path = "sharing_asset_client.rs"]
mod asset;
pub use asset::PeerFileAsset;

const MANAGEMENT_RESPONSE_BYTES: usize = 128 * 1024;
const CATALOGUE_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
#[derive(Clone, Copy)]
enum ResponseBudget {
    Management,
    Catalogue,
    Decision,
}
impl ResponseBudget {
    fn bytes(self) -> usize {
        match self {
            Self::Management => MANAGEMENT_RESPONSE_BYTES,
            Self::Catalogue | Self::Decision => CATALOGUE_RESPONSE_BYTES,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogueLibraries {
    pub libraries: Vec<plurx_core::store::sharing_catalogue_source::SourceLibrary>,
}
fn query_component(value: &str) -> String {
    let mut result = String::new();
    const HEX: &[u8] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            result.push('%');
            result.push(char::from(HEX[(byte >> 4) as usize]));
            result.push(char::from(HEX[(byte & 15) as usize]));
        }
    }
    result
}

/// A peer 429 that names no wait (an older Source, or a capacity refusal that
/// never carried one) is asked again after this long.
const PEER_BUSY_DEFAULT_RETRY_AFTER_SECS: u64 = 1;
/// A peer's `Retry-After` is untrusted input relayed to our own client, so it
/// is bounded: a hostile or broken Source cannot park a browser for minutes.
const PEER_BUSY_MAX_RETRY_AFTER_SECS: u64 = 10;
fn peer_retry_after_secs(value: Option<&HeaderValue>) -> u64 {
    value
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(PEER_BUSY_DEFAULT_RETRY_AFTER_SECS)
        .min(PEER_BUSY_MAX_RETRY_AFTER_SECS)
}

#[derive(Clone, Copy, Debug)]
pub enum PeerError {
    Unavailable,
    /// This completed optional Start is waiting on Source title qualification.
    StartNotPrepared {
        retry_after_secs: u64,
    },
    IdentityMismatch,
    ProtocolUnsupported,
    Authentication,
    InvalidResponse,
    Rejected(StatusCode),
    /// The peer answered 429: it is working on the request, or is at capacity,
    /// and says when to ask again. Distinct from `Rejected` so the wait
    /// survives to the client instead of being flattened into "unavailable".
    Busy {
        retry_after_secs: u64,
    },
    /// An authenticated Start refusal, never a physical cleanup receipt.
    DolbyVisionUnsupported,
    /// A Source's typed 422 refusal of the title itself, one of
    /// [`crate::sharing::start_decode::SOURCE_START_REFUSAL_CODES`],
    /// carried as its code so the viewer is told the cause.
    SourceRefused {
        code: &'static str,
        /// The stage the Source's start failed at, when it named one of
        /// [`crate::sharing::start_decode::SOURCE_START_STAGES`].
        stage: Option<&'static str>,
    },
    /// Any other answer that ended a Start: its status, with the code and
    /// stage it named when they are this build's own. Never the peer's prose.
    SourceFailed {
        status: StatusCode,
        /// One of [`crate::sharing::start_decode::SOURCE_START_FAILURE_CODES`]
        /// or `SOURCE_START_REFUSAL_CODES`, else `SOURCE_START_UNRECOGNIZED`.
        code: &'static str,
        stage: Option<&'static str>,
    },
    /// A Source's typed 503 `startup_timeout` to a Start that carried the
    /// viewer's start clock: its owned work goes on, and the same request
    /// rejoins it. Distinct from `Busy` (429: no capacity right now), which
    /// such a Start may also be answered with; both are retried.
    StartNotYet {
        retry_after_secs: u64,
    },
}

/// The Start capability a Source advertises in its identity handshake: it
/// reads the viewer's remaining start (`x-plurx-startup-remaining-ms`) on a
/// peer Start and may answer it with a typed retryable refusal. A receiver
/// sends that header only to a Source that advertises this, and a Source
/// answers typed retries only to a Start that carried it, so an older peer on
/// either side sees exactly the shapes it always has.
pub const START_BUDGET_FEATURE: &str = "start_budget_v1";

/// A Source that advertises this accepts `POST /sharing/v1/grant/end`: the
/// recipient holding the credential ends its own grant. A receiver sends it
/// only to a Source that advertises it, and otherwise keeps the end pending
/// until the Source upgrades, so no grant is silently left behind.
pub const GRANT_END_FEATURE: &str = "grant_end_v1";
/// One catalogue page read: search, position, size and, only for a Source
/// that advertises [`CATALOGUE_BROWSE_FEATURE`], the browse v2 order.
pub struct PageQuery<'a> {
    pub q: &'a str,
    pub cursor: Option<&'a str>,
    pub limit: usize,
    pub browse: Option<plurx_core::sharing_catalogue::CatalogueSort>,
}
// Older catalogue receivers expect closed JSON shapes. The request header opts in.
pub const ARTWORK_REVISION_HEADER: &str = "cinemashare-artwork-revision";
pub const POSTER_REVISION_HEADER: &str = "x-plurx-poster-revision";
pub fn valid_poster_revision(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Every additive capability this Cinema advertises as a Source.
/// A Source that advertises this answers browse v2 page reads (`browse=2`,
/// optional `sort`) with a `total` and per-item `resolution`. A receiver
/// sends that form only to a Source that advertises it.
pub const CATALOGUE_BROWSE_FEATURE: &str = "catalogue_browse_v2";
/// A receiver sends this when it accepts an address list of any length. Without
/// it a Source answers with the first `OLDER_CINEMA_ENDPOINTS`.
pub const ENDPOINTS_HEADER: &str = "cinemashare-endpoints";
pub const ENDPOINTS_HEADER_VALUE: &str = "all";
/// When the dials to one group of addresses begin: a long list must not open
/// every connection at once for each request, yet its last addresses must
/// still get a chance in the shortest budget a caller gives, one second.
fn dial_delay(index: usize, count: usize) -> Duration {
    const GROUP: usize = 4;
    let groups = u32::try_from(count.div_ceil(GROUP)).unwrap_or(u32::MAX);
    let group = u32::try_from(index / GROUP).unwrap_or(u32::MAX);
    (Duration::from_millis(600) / groups.max(1))
        .min(Duration::from_millis(250))
        .saturating_mul(group)
}
pub const SOURCE_FEATURES: &[&str] = &[
    START_BUDGET_FEATURE,
    GRANT_END_FEATURE,
    CATALOGUE_BROWSE_FEATURE,
];

/// A retryable shared Start answer as B gives it to its viewer: the codes and
/// `Retry-After` a local create answers with (`create_503_not_yet` in the
/// playback contract). From the Source it comes as `PeerError::StartNotYet`
/// (still working) or `PeerError::Busy` (no capacity).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartRetry {
    pub code: StartRetryCode,
    pub retry_after_secs: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartRetryCode {
    /// Source title qualification has not completed.
    SourceNotPrepared,
    /// The owner is still working: `startup_timeout`.
    StartupTimeout,
    /// No start slot is free right now: `media_session_overloaded`.
    Overloaded,
}
impl StartRetryCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StartupTimeout => "startup_timeout",
            Self::SourceNotPrepared => "sharing_source_not_prepared",
            Self::Overloaded => "media_session_overloaded",
        }
    }
}
impl StartRetry {
    /// The retryable answer a budgeted Start's peer refusal carries, if any.
    pub fn from_peer(error: PeerError) -> Option<Self> {
        match error {
            PeerError::StartNotPrepared { retry_after_secs } => Some(Self {
                code: StartRetryCode::SourceNotPrepared,
                retry_after_secs,
            }),
            PeerError::StartNotYet { retry_after_secs } => Some(Self {
                code: StartRetryCode::StartupTimeout,
                retry_after_secs,
            }),
            PeerError::Busy { retry_after_secs } => Some(Self {
                code: StartRetryCode::Overloaded,
                retry_after_secs,
            }),
            _ => None,
        }
    }
    /// The typed answer to the viewer, the way a local create gives it.
    pub fn response(self, message: &str) -> plurxd_media_core::api_error::ApiError {
        plurxd_media_core::api_error::ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: self.code.as_str(),
            message: message.to_owned(),
            retry_after_seconds: self.retry_after_secs,
        }
    }
}
#[derive(Deserialize)]
pub struct Identity {
    #[serde(deserialize_with = "canonical_uuid")]
    pub server_id: Uuid,
    #[serde(deserialize_with = "canonical_uuid")]
    pub catalogue_epoch: Uuid,
    pub name: String,
    pub protocol_min: u8,
    pub protocol_max: u8,
    /// Additive capabilities. A Source that predates them sends none, and a
    /// receiver that predates them ignores the field.
    #[serde(default)]
    pub features: Vec<String>,
}
impl Identity {
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }
}
pub struct PeerArtwork {
    pub bytes: axum::body::Bytes,
    pub digest: [u8; 32],
    pub mime: &'static str,
    pub poster_revision: Option<String>,
}
pub type BodyObserver = Box<dyn FnOnce(BodyReceipt) + Send + Sync>;

/// The C2 meter times data frames handed downstream. While the viewer has
/// stopped polling, the Source socket can be backpressured. Exclude a paced
/// transfer altogether: subtracting the gap would over-credit buffered bytes.
/// The transport still owns framing, progress and cancellation. No read-ahead.
pub fn observed_relay(
    incoming: Body,
    bounds: BodyBounds,
    expected: u64,
    observer: Option<BodyObserver>,
) -> Body {
    use futures_util::{stream::poll_fn, Stream};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::{ready, Poll};
    use tokio::time::Instant;

    let Some(observe) = observer else {
        return relay_body(incoming, bounds, |_| {});
    };
    // Hyper can drop a length-delimited HTTP/1 body immediately after the
    // final frame. The C2 callback runs at both EOF and drop. Only the
    // authenticated body length (including a direct range) proves delivery.
    let paused_at_last_byte = Arc::new(AtomicU64::new(0));
    let pacing = Arc::clone(&paused_at_last_byte);
    let mut stream = relay_body(incoming, bounds, move |mut receipt| {
        if receipt.bytes != expected || expected == 0 {
            return;
        }
        let span = receipt
            .last_byte_at
            .saturating_duration_since(receipt.first_byte_at);
        if Duration::from_nanos(pacing.load(Ordering::Relaxed)) <= span / 10 {
            receipt.complete = true;
            observe(receipt);
        }
    })
    .into_data_stream();
    let mut yielded: Option<Instant> = None;
    let mut paused = Duration::ZERO;
    Body::from_stream(poll_fn(move |cx| {
        // Take once: the Pending interval after the first poll belongs to
        // the Source. Empty frames and a delayed EOF are not data.
        if let Some(at) = yielded.take() {
            paused += at.elapsed();
        }
        let frame = ready!(std::pin::Pin::new(&mut stream).poll_next(cx));
        if matches!(&frame, Some(Ok(bytes)) if !bytes.is_empty()) {
            yielded = Some(Instant::now());
            paused_at_last_byte.store(
                u64::try_from(paused.as_nanos()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
        }
        Poll::Ready(frame)
    }))
}

pub struct PeerConnection {
    sender: SendRequest<Body>,
    connection: tokio::task::JoinHandle<()>,
    host: String,
    verified_endpoint: Option<Endpoint>,
    receiver_presentation_affirmed: bool,
    link_rate: bool,
    body_observer: Option<BodyObserver>,
}

// The socket future is dropped before its lifetime guard, including task
// cancellation and unwinding. A JoinHandle abort request is not the receipt.
type PeerDriverFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), hyper::Error>> + Send>>;
struct GuardedPeerDriver {
    connection: Option<PeerDriverFuture>,
    lifetime: Option<Arc<dyn Send + Sync>>,
}
impl std::future::Future for GuardedPeerDriver {
    type Output = ();
    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        match self
            .connection
            .as_mut()
            .expect("owned peer connection")
            .as_mut()
            .poll(cx)
        {
            std::task::Poll::Pending => std::task::Poll::Pending,
            std::task::Poll::Ready(_) => {
                drop(self.connection.take());
                drop(self.lifetime.take());
                std::task::Poll::Ready(())
            }
        }
    }
}
impl Drop for GuardedPeerDriver {
    fn drop(&mut self) {
        drop(self.connection.take());
        drop(self.lifetime.take());
    }
}

impl Drop for PeerConnection {
    fn drop(&mut self) {
        self.connection.abort();
    }
}
/// Supplies the current egress for a new pinned dial.
pub trait PeerEgress: Send + Sync {
    fn peer_egress(&self) -> PinnedEgress;
}

impl<T: PeerEgress> PeerEgress for Arc<T> {
    fn peer_egress(&self) -> PinnedEgress {
        self.as_ref().peer_egress()
    }
}

impl PeerConnection {
    pub async fn verified(
        egress: &impl PeerEgress,
        endpoints: &[Endpoint],
        expected: &SharingIdentity,
    ) -> Result<(Self, Identity), PeerError> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut peer = Self::connect_pinned(egress, endpoints).await?;
            let identity = peer.verify_identity(expected).await?;
            Ok((peer, identity))
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    pub async fn verified_with_lifetime(
        egress: &impl PeerEgress,
        endpoints: &[Endpoint],
        expected: &SharingIdentity,
        lifetime: Arc<dyn Send + Sync>,
    ) -> Result<(Self, Identity), PeerError> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut peer =
                Self::connect_pinned_with_lifetime(egress, endpoints, Some(lifetime)).await?;
            let identity = peer.verify_identity(expected).await?;
            Ok((peer, identity))
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    // The cleanup-only wrapper may dial the retained approved pin while
    // identity reads are disabled. Only its authenticated exact End echo can
    // produce a cleanup receipt; this helper confers no content authority.
    async fn connect_pinned(
        egress: &impl PeerEgress,
        endpoints: &[Endpoint],
    ) -> Result<Self, PeerError> {
        Self::connect_pinned_with_lifetime(egress, endpoints, None).await
    }
    async fn connect_pinned_with_lifetime(
        egress: &impl PeerEgress,
        endpoints: &[Endpoint],
        lifetime: Option<Arc<dyn Send + Sync>>,
    ) -> Result<Self, PeerError> {
        use futures_util::{stream::FuturesUnordered, StreamExt};
        plurx_core::sharing::validate_endpoints(endpoints)
            .map_err(|_| PeerError::InvalidResponse)?;
        // At most four numeric targets for each approved endpoint. Racing them
        // lets one offline hint coexist with a reachable replica.
        // Losing dials are dropped as soon as a pinned stream wins.
        tokio::time::timeout(Duration::from_secs(5), async {
            let egress = egress.peer_egress();
            use futures_util::FutureExt;
            let mut attempts = FuturesUnordered::new();
            for (index, endpoint) in endpoints.iter().enumerate() {
                let egress = &egress;
                let delay = dial_delay(index, endpoints.len());
                // Validated numeric hints are immediately useful. A stalled
                // Quad100 lookup must not consume a control RPC's full budget
                // before the first already-approved pinned dial begins.
                let mut hints = vec![SocketAddr::new(endpoint.ipv4.into(), endpoint.port)];
                if let Some(ip) = endpoint.ipv6 {
                    hints.push(SocketAddr::new(ip.into(), endpoint.port));
                }
                for address in hints.clone() {
                    attempts.push(
                        async move {
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            dial_numeric_peer(
                                address,
                                &endpoint.ts_fqdn,
                                &endpoint.spki_sha256,
                                egress,
                            )
                            .await
                            .map(|stream| {
                                (
                                    stream,
                                    format!("{}:{}", endpoint.ts_fqdn, endpoint.port),
                                    endpoint.clone(),
                                )
                            })
                        }
                        .boxed(),
                    );
                }
                attempts.push(
                    async move {
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        let addresses =
                            plurx_core::sharing_dns::resolve_tailnet(&endpoint.ts_fqdn, egress)
                                .await
                                .unwrap_or_default();
                        let mut resolved = FuturesUnordered::new();
                        let mut considered = hints;
                        for ip in addresses {
                            let address = SocketAddr::new(ip, endpoint.port);
                            if considered.contains(&address) {
                                continue;
                            }
                            if considered.len() == 4 {
                                break;
                            }
                            considered.push(address);
                            resolved.push(async move {
                                dial_numeric_peer(
                                    address,
                                    &endpoint.ts_fqdn,
                                    &endpoint.spki_sha256,
                                    egress,
                                )
                                .await
                                .map(|stream| {
                                    (
                                        stream,
                                        format!("{}:{}", endpoint.ts_fqdn, endpoint.port),
                                        endpoint.clone(),
                                    )
                                })
                            });
                        }
                        while let Some(result) = resolved.next().await {
                            if result.is_ok() {
                                return result;
                            }
                        }
                        Err(plurx_core::error::StoreError::Identity(
                            "sharing peer unavailable".into(),
                        ))
                    }
                    .boxed(),
                );
            }
            while let Some(result) = attempts.next().await {
                if let Ok((stream, host, endpoint)) = result {
                    drop(attempts);
                    let mut peer = Self::from_stream_with_lifetime(stream, host, lifetime).await?;
                    peer.verified_endpoint = Some(endpoint);
                    return Ok(peer);
                }
            }
            Err(PeerError::Unavailable)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    /// The receiver's own connection over an already-open fixture stream, as
    /// though `verified_with_lifetime` had pinned `endpoint`: what a Source
    /// fixture on loopback uses to drive the exact receiver exchanges.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn fixture_verified(
        stream: tokio::net::TcpStream,
        endpoint: Endpoint,
    ) -> Result<Self, PeerError> {
        let host = format!("{}:{}", endpoint.ts_fqdn, endpoint.port);
        let mut peer = Self::from_stream(stream, host).await?;
        peer.verified_endpoint = Some(endpoint);
        Ok(peer)
    }
    #[cfg(any(test, feature = "test-support"))]
    async fn from_stream<
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    >(
        stream: S,
        host: String,
    ) -> Result<Self, PeerError> {
        Self::from_stream_with_lifetime(stream, host, None).await
    }
    async fn from_stream_with_lifetime<
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    >(
        stream: S,
        host: String,
        lifetime: Option<Arc<dyn Send + Sync>>,
    ) -> Result<Self, PeerError> {
        let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| PeerError::Unavailable)?;
        Ok(Self {
            sender,
            connection: tokio::spawn(GuardedPeerDriver {
                connection: Some(Box::pin(connection)),
                lifetime,
            }),
            host,
            verified_endpoint: None,
            receiver_presentation_affirmed: false,
            link_rate: false,
            body_observer: None,
        })
    }
    pub fn observe_body(
        mut self,
        observer: impl FnOnce(BodyReceipt) + Send + Sync + 'static,
    ) -> Self {
        self.body_observer = Some(Box::new(observer));
        self
    }

    pub fn supports_link_rate(&self) -> bool {
        self.link_rate
    }

    pub fn receiver_presentation_affirmed(&self) -> bool {
        self.receiver_presentation_affirmed
    }
    pub fn verified_endpoint(&self) -> Option<&Endpoint> {
        self.verified_endpoint.as_ref()
    }
    async fn verify_identity(&mut self, expected: &SharingIdentity) -> Result<Identity, PeerError> {
        let identity: Identity = self.identity().await?;
        if identity.server_id != expected.server_id
            || identity.catalogue_epoch != expected.catalogue_epoch
        {
            return Err(PeerError::IdentityMismatch);
        }
        if identity.protocol_min > 1
            || identity.protocol_max < 1
            || identity.protocol_min > identity.protocol_max
        {
            return Err(PeerError::ProtocolUnsupported);
        }
        if identity.name.len() > 128 || identity.name.chars().any(char::is_control) {
            return Err(PeerError::InvalidResponse);
        }
        if identity.features.len() > 32 || identity.features.iter().any(|f| f.len() > 64) {
            return Err(PeerError::InvalidResponse);
        }
        self.link_rate = identity.supports(LINK_RATE_FEATURE);
        Ok(identity)
    }
    async fn request<T: DeserializeOwned>(
        &mut self,
        method: Method,
        path: &str,
        credential: Option<&Secret>,
        payload: Option<&Secret>,
    ) -> Result<T, PeerError> {
        self.request_with_budget(
            method,
            path,
            credential,
            payload,
            ResponseBudget::Management,
        )
        .await
    }
    async fn request_with_budget<T: DeserializeOwned>(
        &mut self,
        method: Method,
        path: &str,
        credential: Option<&Secret>,
        payload: Option<&Secret>,
        budget: ResponseBudget,
    ) -> Result<T, PeerError> {
        let deadline = if matches!(budget, ResponseBudget::Decision) {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(5)
        };
        tokio::time::timeout(deadline, async {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header(header::HOST, &self.host)
                .header(header::ACCEPT, "application/json")
                .header(ENDPOINTS_HEADER, ENDPOINTS_HEADER_VALUE)
                // This receiver relays a Dolby Vision Start; the Source's
                // shared decision plans Dolby Vision only when it is told so.
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                );
            if self.link_rate && matches!(budget, ResponseBudget::Decision) {
                request = request.header("x-plurx-receiver-link", "v1");
            }
            if let Some(secret) = credential {
                let mut value = HeaderValue::from_str(&format!("CinemaShare {}", secret.expose()))
                    .map_err(|_| PeerError::InvalidResponse)?;
                value.set_sensitive(true);
                request = request.header(header::AUTHORIZATION, value);
            }
            if payload.is_some() {
                request = request.header(header::CONTENT_TYPE, "application/json");
            }
            if matches!(budget, ResponseBudget::Catalogue) {
                request = request.header(ARTWORK_REVISION_HEADER, "1");
            }
            let request = request
                .body(
                    payload
                        .map(|secret| Body::from(secret.expose().to_owned()))
                        .unwrap_or_else(Body::empty),
                )
                .map_err(|_| PeerError::InvalidResponse)?;
            // Consuming a response body does not itself make Hyper's HTTP/1
            // dispatch channel ready for the next request. Wait within the
            // same deadline before reusing the pinned connection.
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self
                .sender
                .send_request(request)
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            // Limit the stream even when Content-Length is absent or false.
            let bytes = axum::body::to_bytes(
                Body::new(
                    response
                        .into_body()
                        .map_err(|_| std::io::Error::other("sharing peer body")),
                ),
                if status.is_success() {
                    budget.bytes()
                } else {
                    MANAGEMENT_RESPONSE_BYTES
                },
            )
            .await
            .map_err(|_| PeerError::InvalidResponse)?;
            // Consume bounded error bodies so rotation status can be followed
            // by its mutation on the same connection. Never expose their text.
            if status == StatusCode::UNAUTHORIZED {
                return Err(PeerError::Authentication);
            }
            if status == StatusCode::UPGRADE_REQUIRED {
                return Err(PeerError::ProtocolUnsupported);
            }
            if !status.is_success() {
                // A typed wait (429 or 503 with Retry-After) stays a wait.
                return Err(peer_status_refusal(status, retry_after.as_ref()));
            }
            serde_json::from_slice(&bytes).map_err(|_| PeerError::InvalidResponse)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    /// Only this closed binary operation has the artwork response budget.
    /// Caller owns the byte reservation before any frame is collected.
    pub async fn artwork(
        &mut self,
        credential: &Secret,
        resource: &plurx_core::sharing_artwork::SourceArtResource,
    ) -> Result<PeerArtwork, PeerError> {
        use sha2::{Digest, Sha256};
        tokio::time::timeout(Duration::from_secs(5), async {
            let expected = resource
                .reference_unverified()
                .map_err(|_| PeerError::InvalidResponse)?;
            let mut auth = HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                .map_err(|_| PeerError::InvalidResponse)?;
            auth.set_sensitive(true);
            let request = Request::builder()
                .method(Method::GET)
                .uri(format!("/sharing/v1/art/{}", resource.as_str()))
                .header(header::HOST, &self.host)
                .header(header::AUTHORIZATION, auth)
                .header(header::ACCEPT_ENCODING, "identity")
                .body(Body::empty())
                .map_err(|_| PeerError::InvalidResponse)?;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self
                .sender
                .send_request(request)
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let status = response.status();
            if status != StatusCode::OK {
                let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
                axum::body::to_bytes(Body::new(response.into_body()), MANAGEMENT_RESPONSE_BYTES)
                    .await
                    .map_err(|_| PeerError::InvalidResponse)?;
                return Err(if status == StatusCode::UNAUTHORIZED {
                    PeerError::Authentication
                } else {
                    peer_status_refusal(status, retry_after.as_ref())
                });
            }
            let headers = response.headers();
            for name in [
                "x-plurx-art-bytes",
                "content-length",
                "content-encoding",
                "x-plurx-art-variant",
                "x-plurx-art-sha256",
                "content-type",
            ] {
                if headers.get_all(name).iter().count() != 1 {
                    return Err(PeerError::InvalidResponse);
                }
            }
            let text = |name: &str| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(PeerError::InvalidResponse)
            };
            let len_text = text("x-plurx-art-bytes")?;
            let len = len_text
                .parse::<usize>()
                .map_err(|_| PeerError::InvalidResponse)?;
            if len == 0
                || len > plurx_core::sharing_artwork::MAX_ART_BYTES
                || len.to_string() != len_text
                || text("content-length")? != len_text
                || text("content-encoding")? != "identity"
                || text("x-plurx-art-variant")? != expected.variant.label()
            {
                return Err(PeerError::InvalidResponse);
            }
            let digest_text = text("x-plurx-art-sha256")?;
            let digest: [u8; 32] = hex::decode(digest_text)
                .map_err(|_| PeerError::InvalidResponse)?
                .try_into()
                .map_err(|_| PeerError::InvalidResponse)?;
            if hex::encode(digest) != digest_text {
                return Err(PeerError::InvalidResponse);
            }
            let mime = match text("content-type")? {
                "image/jpeg" => "image/jpeg",
                "image/png" => "image/png",
                "image/gif" => "image/gif",
                "image/webp" => "image/webp",
                _ => return Err(PeerError::InvalidResponse),
            };
            let poster_revision = headers
                .get(POSTER_REVISION_HEADER)
                .filter(|_| headers.get_all(POSTER_REVISION_HEADER).iter().count() == 1)
                .and_then(|value| value.to_str().ok())
                .filter(|value| valid_poster_revision(value))
                .map(str::to_owned);
            let mut body = response.into_body();
            let mut bytes = Vec::with_capacity(len);
            while let Some(frame) = body.frame().await {
                let frame = frame.map_err(|_| PeerError::Unavailable)?;
                if let Ok(data) = frame.into_data() {
                    if data.len() > len.saturating_sub(bytes.len()) {
                        return Err(PeerError::InvalidResponse);
                    }
                    bytes.extend_from_slice(&data);
                } else {
                    return Err(PeerError::InvalidResponse);
                }
            }
            if bytes.len() != len || <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                return Err(PeerError::InvalidResponse);
            }
            Ok(PeerArtwork {
                bytes: axum::body::Bytes::from(bytes),
                digest,
                mime,
                poster_revision,
            })
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    /// One pinned H1 exchange, without redirect, retry or reply normalization.
    /// Dropping this future cancels waiting; it does not assert Source rollback.
    #[allow(dead_code)] // Candidate transport remains unwired until Source/B authority integration.
    pub async fn file_start(
        &mut self,
        credential: &Secret,
        expected: &plurxd_media_core::transcode::source_playback::SourcePlaybackTarget,
        viewer_hash: &str,
        request_json: &str,
        startup_remaining: Option<Duration>,
    ) -> Result<crate::sharing::direct_wire::DecodedSourceStart, PeerError> {
        crate::sharing::start_decode::validate_source_start_request(
            request_json.as_bytes(),
            expected,
        )
        .map_err(|_| PeerError::InvalidResponse)?;
        // B decodes only the presentation its own canonical request names.
        let wrapper = serde_json::from_str::<serde_json::Value>(request_json)
            .map_err(|_| PeerError::InvalidResponse)?;
        if !self.link_rate && wrapper.get("link").is_some() {
            return Err(PeerError::InvalidResponse);
        }
        let direct = wrapper.get("session").is_some_and(|session| {
            crate::sharing::direct_wire::session_presentation_is_direct(session)
        });
        if viewer_hash.len() != 64
            || !viewer_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(PeerError::InvalidResponse);
        }
        tokio::time::timeout(Duration::from_secs(310), async {
            let mut authorization =
                HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                    .map_err(|_| PeerError::InvalidResponse)?;
            authorization.set_sensitive(true);
            let mut viewer =
                HeaderValue::from_str(viewer_hash).map_err(|_| PeerError::InvalidResponse)?;
            viewer.set_sensitive(true);
            let mut request = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/sharing/v1/items/{}/files/{}/sessions",
                    expected.item_id.as_str(),
                    expected.file_id.as_str()
                ))
                .header(header::HOST, &self.host)
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, authorization)
                .header("cinemashare-viewer", viewer)
                .header(
                    crate::sharing::receiver_presentation::RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::RECEIVER_HEADER_VALUE,
                )
                // This receiver's Start decoder admits a Dolby Vision range
                // and profile (see `sharing_start_decode`).
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                )
                // This receiver's refusal decoder reads an optional `stage`.
                .header(
                    crate::sharing::receiver_presentation::START_REFUSAL_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE,
                );
            // Outside the canonical body: the Source's Start identity is the
            // digest of those bytes, so a re-post with less time left is
            // still the same Start.
            if self.link_rate {
                request = request.header("x-plurx-receiver-link", "v1");
            }
            if let Some(remaining) = startup_remaining {
                request = request.header(
                    plurxd_media_core::transcode::source_playback::STARTUP_REMAINING_HEADER,
                    remaining.as_millis().to_string(),
                );
            }
            let request = request
                .body(Body::from(request_json.to_owned()))
                .map_err(|_| PeerError::InvalidResponse)?;
            self.receiver_presentation_affirmed = true;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self
                .sender
                .send_request(request)
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let bytes = axum::body::to_bytes(
                Body::new(
                    response
                        .into_body()
                        .map_err(|_| std::io::Error::other("sharing peer body")),
                ),
                if status.is_success() {
                    CATALOGUE_RESPONSE_BYTES
                } else {
                    MANAGEMENT_RESPONSE_BYTES
                },
            )
            .await
            .map_err(|_| PeerError::InvalidResponse)?;
            if status == StatusCode::UNAUTHORIZED {
                return Err(PeerError::Authentication);
            }
            if status == StatusCode::UPGRADE_REQUIRED {
                return Err(PeerError::ProtocolUnsupported);
            }
            if !status.is_success() {
                return Err(source_start_refusal(
                    status,
                    &bytes,
                    startup_remaining.map(|_| retry_after.as_ref()),
                ));
            }
            crate::sharing::direct_wire::decode_source_start(&bytes, expected, direct)
                .map_err(|_| PeerError::InvalidResponse)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }

    pub async fn file_decision(
        &mut self,
        credential: &Secret,
        input: &crate::sharing::decision_wire::SourceDecisionRequest,
    ) -> Result<crate::sharing::decision_wire::SourceDecisionReply, PeerError> {
        let bytes = if self.link_rate || input.link.is_none() {
            serde_json::to_string(input)
        } else {
            // The legacy request is closed. Never send even a null extension.
            let mut legacy = serde_json::to_value(input).map_err(|_| PeerError::InvalidResponse)?;
            legacy
                .as_object_mut()
                .ok_or(PeerError::InvalidResponse)?
                .remove("link");
            serde_json::to_string(&legacy)
        }
        .map_err(|_| PeerError::InvalidResponse)?;
        if bytes.len() > 128 * 1024 {
            return Err(PeerError::InvalidResponse);
        }
        let payload = Secret::from_cleartext(bytes);
        let reply: crate::sharing::decision_wire::SourceDecisionReply = self
            .request_with_budget(
                Method::POST,
                &format!(
                    "/sharing/v1/items/{}/files/{}/decision",
                    input.reference.item_id.as_str(),
                    input.reference.file_id.as_str()
                ),
                Some(credential),
                Some(&payload),
                ResponseBudget::Decision,
            )
            .await?;
        if reply.protocol != 1
            || reply.reference != input.reference
            || (!self.link_rate
                && (reply.decision.get("fit").is_some()
                    || reply.decision.get("prior_kbps").is_some()))
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(reply)
    }

    pub async fn current_scope(
        &mut self,
        credential: &Secret,
        request: &plurx_core::sharing_catalogue_details::SourceScopeRequest,
    ) -> Result<bool, PeerError> {
        request.validate().map_err(|_| PeerError::InvalidResponse)?;
        let payload = Secret::from_cleartext(
            serde_json::to_string(request).map_err(|_| PeerError::InvalidResponse)?,
        );
        let response: plurx_core::sharing_catalogue_details::SourceScopeResponse = self
            .request(
                Method::POST,
                "/sharing/v1/current-scope",
                Some(credential),
                Some(&payload),
            )
            .await?;
        Ok(response.authorized)
    }
    pub async fn catalogue_libraries(
        &mut self,
        credential: &Secret,
    ) -> Result<CatalogueLibraries, PeerError> {
        let response: CatalogueLibraries = self
            .request_with_budget(
                Method::GET,
                "/sharing/v1/libraries",
                Some(credential),
                None,
                ResponseBudget::Catalogue,
            )
            .await?;
        if response.libraries.len() > plurx_core::sharing::MAX_LIBRARIES
            || response
                .libraries
                .iter()
                .any(|l| l.name.len() > 256 || !matches!(l.kind.as_str(), "movies" | "shows"))
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(response)
    }
    pub async fn catalogue_page(
        &mut self,
        credential: &Secret,
        library: &SourceId,
        parent: Option<&SourceId>,
        page: PageQuery<'_>,
    ) -> Result<CataloguePeerPage, PeerError> {
        let PageQuery {
            q,
            cursor,
            limit,
            browse,
        } = page;
        if q.len() > 512
            || q.chars().any(char::is_control)
            || cursor.is_some_and(|s| s.len() > MAX_CURSOR_BYTES)
            || !(1..=MAX_PAGE_SIZE).contains(&limit)
        {
            return Err(PeerError::InvalidResponse);
        }
        let mut path = match parent {
            None => format!("/sharing/v1/libraries/{}/items", library.as_str()),
            Some(parent) => format!("/sharing/v1/items/{}/children", parent.as_str()),
        };
        path.push_str(&format!("?limit={limit}&q={}", query_component(q)));
        // The v2 form only to a Source that advertised it (the caller checks).
        if let Some(sort) = browse {
            path.push_str("&browse=2");
            if sort != plurx_core::sharing_catalogue::CatalogueSort::Title {
                path.push_str("&sort=");
                path.push_str(sort.label());
            }
        }
        if let Some(cursor) = cursor {
            path.push_str("&cursor=");
            path.push_str(&query_component(cursor));
        }
        let response: CataloguePeerPage = self
            .request_with_budget(
                Method::GET,
                &path,
                Some(credential),
                None,
                ResponseBudget::Catalogue,
            )
            .await?;
        response
            .validate()
            .map_err(|_| PeerError::InvalidResponse)?;
        if response.items.len() > limit
            || response
                .items
                .iter()
                .any(|item| &item.library_id != library || item.parent_id.as_ref() != parent)
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(response)
    }
    pub async fn catalogue_item(
        &mut self,
        credential: &Secret,
        item: &SourceId,
    ) -> Result<plurx_core::sharing_catalogue_details::SourceItemDetails, PeerError> {
        let response: plurx_core::sharing_catalogue_details::SourceItemDetails = self
            .request_with_budget(
                Method::GET,
                &format!("/sharing/v1/items/{}?presentation=1", item.as_str()),
                Some(credential),
                None,
                ResponseBudget::Catalogue,
            )
            .await?;
        response
            .validate()
            .map_err(|_| PeerError::InvalidResponse)?;
        if &response.item.item_id != item {
            return Err(PeerError::InvalidResponse);
        }
        Ok(response)
    }
    pub async fn catalogue_batch(
        &mut self,
        credential: &Secret,
        batch: &MetadataBatch,
    ) -> Result<CataloguePeerBatch, PeerError> {
        batch.validate().map_err(|_| PeerError::InvalidResponse)?;
        let payload = Secret::from_cleartext(
            serde_json::to_string(batch).map_err(|_| PeerError::InvalidResponse)?,
        );
        let response: CataloguePeerBatch = self
            .request_with_budget(
                Method::POST,
                "/sharing/v1/items:batch",
                Some(credential),
                Some(&payload),
                ResponseBudget::Catalogue,
            )
            .await?;
        response
            .validate(batch)
            .map_err(|_| PeerError::InvalidResponse)?;
        Ok(response)
    }
    async fn identity(&mut self) -> Result<Identity, PeerError> {
        self.request(Method::GET, "/sharing/v1/identity", None, None)
            .await
    }
    pub async fn claim<T: DeserializeOwned>(&mut self, payload: &Secret) -> Result<T, PeerError> {
        self.request(Method::POST, "/sharing/v1/claims", None, Some(payload))
            .await
    }
    pub async fn grant<T: DeserializeOwned>(
        &mut self,
        credential: &Secret,
    ) -> Result<T, PeerError> {
        self.request(Method::GET, "/sharing/v1/grant", Some(credential), None)
            .await
    }
    /// End this recipient's own grant. Only reduces access.
    pub async fn end_grant(&mut self, credential: &Secret) -> Result<serde_json::Value, PeerError> {
        self.request(
            Method::POST,
            "/sharing/v1/grant/end",
            Some(credential),
            None,
        )
        .await
    }
    pub async fn endpoints<T: DeserializeOwned>(
        &mut self,
        credential: &Secret,
    ) -> Result<T, PeerError> {
        self.request(Method::GET, "/sharing/v1/endpoints", Some(credential), None)
            .await
    }
    pub async fn rotate(
        &mut self,
        credential: &Secret,
        payload: &Secret,
    ) -> Result<serde_json::Value, PeerError> {
        self.request(
            Method::POST,
            "/sharing/v1/grant/rotation",
            Some(credential),
            Some(payload),
        )
        .await
    }
    pub async fn rotation_status(
        &mut self,
        credential: &Secret,
        request: Uuid,
        grant: Uuid,
    ) -> Result<serde_json::Value, PeerError> {
        self.request(
            Method::GET,
            &format!("/sharing/v1/grant/rotation/{request}?grant_id={grant}"),
            Some(credential),
            None,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Response;
    use bytes::Bytes;
    use http_body_util::Full;
    use std::sync::{Arc, Mutex};
    #[test]
    fn a_long_address_list_is_dialled_in_groups_and_its_last_still_gets_time() {
        assert!((0..4).all(|index| dial_delay(index, 4).is_zero()));
        assert!((0..4).all(|index| dial_delay(index, 100).is_zero()));
        assert_eq!(dial_delay(4, 6), Duration::from_millis(250));
        for count in [5, 30, 100, 1000] {
            assert!(dial_delay(4, count) > Duration::ZERO);
            assert!(dial_delay(count - 1, count) < Duration::from_millis(600));
        }
    }
    type Requests = Arc<Mutex<Vec<(String, bool, usize)>>>;
    async fn fixture(
        status: StatusCode,
        payload: serde_json::Value,
    ) -> (PeerConnection, Requests, tokio::task::JoinHandle<()>) {
        let (client, server) = tokio::io::duplex(32768);
        let requests: Requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let server = tokio::spawn(async move {
            let service =
                hyper::service::service_fn(move |request: Request<hyper::body::Incoming>| {
                    let log = log.clone();
                    let payload = payload.clone();
                    async move {
                        let path = request.uri().to_string();
                        let auth = request.headers().contains_key(header::AUTHORIZATION);
                        let body = request
                            .into_body()
                            .collect()
                            .await
                            .expect("fixture body")
                            .to_bytes();
                        log.lock()
                            .expect("fixture log")
                            .push((path, auth, body.len()));
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(status)
                                .header(
                                    header::LOCATION,
                                    "https://outside.example.invalid/credential-sink",
                                )
                                .header(header::RETRY_AFTER, "3")
                                .body(Full::new(Bytes::from(
                                    serde_json::to_vec(&payload).expect("fixture response"),
                                )))
                                .expect("fixture response"),
                        )
                    }
                });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(server), service)
                .await;
        });
        (
            PeerConnection::from_stream(client, "source.fixture.ts.net:32443".into())
                .await
                .expect("fixture connection"),
            requests,
            server,
        )
    }
    // HTTP/1's length encoder may drop the body after its final data frame.
    // Exercise the actual dispatcher, including an upstream short write.
    #[tokio::test]
    async fn sharing_link_http1_records_only_the_complete_content_length() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::time::Instant;

        const LENGTH: u64 = 4 * 65536;
        for chunks in [4, 3] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut viewer = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let (send, mut receipt) = tokio::sync::oneshot::channel();
            let incoming =
                Body::from_stream(futures_util::stream::unfold(0, move |i| async move {
                    if i == chunks {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Some((
                        Ok::<_, std::io::Error>(Bytes::from_static(&[7; 65536])),
                        i + 1,
                    ))
                }));
            let body = observed_relay(
                incoming,
                BodyBounds {
                    head_deadline: Instant::now() + Duration::from_secs(10),
                    idle: Duration::from_secs(10),
                },
                LENGTH,
                Some(Box::new(move |sample| {
                    let _ = send.send(sample);
                })),
            );
            let body = Mutex::new(Some(body));
            let server = tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_| {
                    let response = Response::builder()
                        .header(header::CONTENT_LENGTH, LENGTH)
                        .body(body.lock().unwrap().take().unwrap())
                        .unwrap();
                    std::future::ready(Ok::<_, std::convert::Infallible>(response))
                });
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await
            });
            viewer
                .write_all(b"GET /segment HTTP/1.1\r\nHost: receiver\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut wire = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), viewer.read_to_end(&mut wire))
                .await
                .unwrap()
                .unwrap();
            let result = server.await.unwrap();
            let start = wire
                .windows(4)
                .position(|part| part == b"\r\n\r\n")
                .unwrap()
                + 4;
            let delivered = (wire.len() - start) as u64;
            if chunks == 3 {
                // On a short write Hyper can discard the last buffered frame.
                assert!(result.is_err());
                assert!(delivered > 0 && delivered < LENGTH);
                assert!(receipt.try_recv().is_err());
            } else {
                result.unwrap();
                assert_eq!(delivered, LENGTH);
                let sample = receipt
                    .try_recv()
                    .expect("HTTP/1 delivered all declared bytes");
                assert!(sample.complete);
                assert_eq!(sample.bytes, LENGTH);
                assert!(sample.last_byte_at > sample.first_byte_at);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sharing_link_viewer_pacing_skips_the_rate_but_does_not_change_delivery() {
        use tokio::time::{advance, Instant};
        for (delay, measured) in [(0, true), (500, false)] {
            let (send, mut receive) = tokio::sync::oneshot::channel();
            let incoming = Body::from_stream(futures_util::stream::unfold(0, |chunk| async move {
                if chunk == 3 {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
                Some((
                    Ok::<_, std::io::Error>(Bytes::from_static(&[7; 131072])),
                    chunk + 1,
                ))
            }));
            let mut body = observed_relay(
                incoming,
                BodyBounds {
                    head_deadline: Instant::now() + Duration::from_secs(10),
                    idle: Duration::from_secs(10),
                },
                3 * 131072,
                Some(Box::new(move |receipt| {
                    let _ = send.send(receipt);
                })),
            );
            for chunk in 0..3 {
                if chunk != 0 {
                    advance(Duration::from_millis(delay)).await;
                }
                let data = body
                    .frame()
                    .await
                    .expect("frame")
                    .expect("untouched transport")
                    .into_data()
                    .expect("data");
                assert_eq!(data.len(), 131072);
                assert!(data.iter().all(|byte| *byte == 7));
            }
            // A blocked final flush has no bearing on the measured bytes.
            advance(Duration::from_secs(3)).await;
            assert!(body.frame().await.is_none());
            let receipt = receive.try_recv().ok();
            assert_eq!(receipt.is_some(), measured);
            if let Some(receipt) = receipt {
                assert!(receipt.complete);
                assert_eq!(receipt.bytes, 3 * 131072);
                assert_eq!(
                    receipt.last_byte_at - receipt.first_byte_at,
                    Duration::from_millis(50)
                );
            }
        }
    }

    #[tokio::test]
    async fn sharing_link_peer_sends_only_negotiated_decision_and_start() {
        use crate::sharing::decision_wire::{LinkRate, SourceDecisionRequest};
        use plurx_core::sharing_catalogue_details::FileRevision;
        use plurxd_media_core::transcode::source_playback::SourcePlaybackTarget;
        let input = SourceDecisionRequest {
            link: Some(LinkRate { down_kbps: 12000, age_ms: 80 }),
            reference: SourcePlaybackTarget {
                server_id: Uuid::new_v4(), catalogue_epoch: Uuid::new_v4(),
                library_id: SourceId::parse("9007199254740993").expect("library"),
                item_id: SourceId::parse("9223372036854775807").expect("item"),
                file_id: SourceId::parse("0").expect("file"),
                revision: FileRevision::parse(&"d".repeat(64)).expect("revision"),
            },
            caps: serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]})).expect("actual caps"),
            audio: Some(2), subtitle: Some(3), audio_offset_ms: Some(-100), force: None,
        };
        let credential = plurx_core::sharing::new_secret().expect("credential");
        let wrapper = serde_json::json!({
            "reference": input.reference,
            "session": {"request_id": Uuid::new_v4(), "playback_id": "fixture"}
        });
        for negotiated in [false, true] {
            let (client, server) = tokio::io::duplex(32768);
            let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
            let server = tokio::spawn(async move {
                let service =
                    hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                        let send = send.clone();
                        async move {
                            let header = req.headers().get("x-plurx-receiver-link").cloned();
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            send.send((
                                header,
                                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                            ))
                            .unwrap();
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::UNAUTHORIZED)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            )
                        }
                    });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(server), service)
                    .await;
            });
            let mut peer =
                PeerConnection::from_stream(client, "source.fixture.ts.net:32443".into())
                    .await
                    .expect("fixture connection");
            peer.link_rate = negotiated;
            if !negotiated {
                let mut unnegotiated = wrapper.clone();
                unnegotiated["link"] = serde_json::json!(input.link);
                assert!(matches!(
                    peer.file_start(
                        &credential,
                        &input.reference,
                        &"a".repeat(64),
                        &unnegotiated.to_string(),
                        None
                    )
                    .await,
                    Err(PeerError::InvalidResponse)
                ));
                assert!(receive.try_recv().is_err());
            }
            let mut decision = serde_json::to_value(&input).unwrap();
            if !negotiated {
                decision.as_object_mut().unwrap().remove("link");
            }
            let _ = peer.file_decision(&credential, &input).await;
            let (header, observed) = tokio::time::timeout(Duration::from_secs(2), receive.recv())
                .await
                .expect("wire request")
                .expect("recorded wrapper");
            assert_eq!(
                header.as_ref().map(|h| h.as_bytes()),
                negotiated.then_some(b"v1".as_slice())
            );
            assert_eq!(observed, decision);

            let mut start = wrapper.clone();
            if negotiated {
                start["link"] = serde_json::json!(input.link);
            }
            let _ = peer
                .file_start(
                    &credential,
                    &input.reference,
                    &"a".repeat(64),
                    &start.to_string(),
                    None,
                )
                .await;
            let (header, observed) = tokio::time::timeout(Duration::from_secs(2), receive.recv())
                .await
                .expect("wire request")
                .expect("recorded wrapper");
            assert_eq!(
                header.as_ref().map(|h| h.as_bytes()),
                negotiated.then_some(b"v1".as_slice())
            );
            assert_eq!(observed, start);
            server.abort();
        }
    }

    #[tokio::test]
    async fn sharing_decision_client_binds_complete_reference_and_refuses_redirect_or_body_amplification(
    ) {
        use crate::sharing::decision_wire::SourceDecisionRequest;
        use plurx_core::sharing_catalogue_details::FileRevision;
        use plurxd_media_core::transcode::source_playback::SourcePlaybackTarget;
        let input = SourceDecisionRequest {
            reference: SourcePlaybackTarget {
                server_id: Uuid::new_v4(), catalogue_epoch: Uuid::new_v4(),
                library_id: SourceId::parse("9007199254740993").expect("library"),
                item_id: SourceId::parse("9223372036854775807").expect("item"),
                file_id: SourceId::parse("0").expect("file"),
                revision: FileRevision::parse(&"d".repeat(64)).expect("revision"),
            },
            caps: serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]})).expect("actual caps"),
            audio: Some(2), subtitle: Some(3), audio_offset_ms: Some(-100), force: None,
        };
        let credential = plurx_core::sharing::new_secret().expect("credential");
        for case in 0..10 {
            let mut payload =
                serde_json::json!({"protocol":1,"reference":input.reference,"decision":{}});
            match case {
                1 => payload["protocol"] = serde_json::json!(2),
                2 => payload["reference"]["server_id"] = serde_json::json!(Uuid::new_v4()),
                3 => payload["reference"]["catalogue_epoch"] = serde_json::json!(Uuid::new_v4()),
                4 => payload["reference"]["library_id"] = serde_json::json!("1"),
                5 => payload["reference"]["item_id"] = serde_json::json!("1"),
                6 => payload["reference"]["file_id"] = serde_json::json!("1"),
                7 => payload["reference"]["revision"] = serde_json::json!("e".repeat(64)),
                8 => (),
                9 => {
                    payload["decision"] = serde_json::json!(["x".repeat(CATALOGUE_RESPONSE_BYTES)])
                }
                _ => (),
            }
            let status = if case == 8 {
                StatusCode::TEMPORARY_REDIRECT
            } else {
                StatusCode::OK
            };
            let (mut peer, requests, server) = fixture(status, payload).await;
            assert_eq!(
                peer.file_decision(&credential, &input).await.is_ok(),
                case == 0,
                "closed envelope {case}"
            );
            {
                let requests = requests.lock().expect("requests");
                assert_eq!(requests.len(), 1, "no redirect or replacement request");
                assert_eq!(
                    requests[0].0,
                    "/sharing/v1/items/9223372036854775807/files/0/decision"
                );
                assert!(requests[0].1);
                assert_eq!(
                    requests[0].2,
                    serde_json::to_vec(&input).expect("body").len()
                );
            }
            drop(peer);
            server.abort();
            let _ = server.await;
        }
    }
    /// A Source 429 is a typed wait, not an opaque failure: the client keeps
    /// the Source's `Retry-After` so the receiver can hand it to the browser.
    #[tokio::test]
    async fn sharing_art_client_keeps_source_429_and_its_retry_after() {
        use plurx_core::{
            secrets::CredentialKey,
            sharing_artwork::{artwork_expiry, ArtKind, ArtVariant, SourceArtReference},
            sharing_catalogue_details::CatalogueRevisionKey,
        };
        let identity = SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 1,
        };
        let key = CredentialKey::from_bytes([1; 32]);
        let envelope =
            CatalogueRevisionKey::generate_sealed(&key, identity.clone()).expect("fixture key");
        let key = CatalogueRevisionKey::open(&key, identity.clone(), &envelope).expect("open");
        let now = plurxd_base::clock::clock_ms();
        let resource = key
            .issue_art(
                &SourceArtReference {
                    server_id: identity.server_id,
                    catalogue_epoch: identity.catalogue_epoch,
                    grant_id: Uuid::new_v4(),
                    library_id: SourceId::parse("1").expect("lib"),
                    item_id: SourceId::parse("1").expect("item"),
                    kind: ArtKind::Poster,
                    variant: ArtVariant::W300,
                    expires_at_ms: artwork_expiry(now).expect("expiry"),
                },
                now,
            )
            .expect("resource");
        let credential = plurx_core::sharing::new_secret().expect("credential");
        let (mut peer, requests, server) = fixture(
            StatusCode::TOO_MANY_REQUESTS,
            serde_json::json!({"code":"sharing_art_variant_busy"}),
        )
        .await;
        for _ in 0..2 {
            assert!(matches!(
                peer.artwork(&credential, &resource).await,
                Err(PeerError::Busy {
                    retry_after_secs: 3
                })
            ));
        }
        assert_eq!(requests.lock().expect("requests").len(), 2);
        drop(peer);
        server.abort();
        let _ = server.await;
        // The wait is untrusted input bound for a browser: missing or garbled
        // falls back to the default, and a long one is capped.
        for (value, expected) in [
            (None, PEER_BUSY_DEFAULT_RETRY_AFTER_SECS),
            (Some("soon"), PEER_BUSY_DEFAULT_RETRY_AFTER_SECS),
            (Some("4"), 4),
            (Some("99999"), PEER_BUSY_MAX_RETRY_AFTER_SECS),
        ] {
            let header = value.map(|v| HeaderValue::from_str(v).expect("value"));
            assert_eq!(
                peer_retry_after_secs(header.as_ref()),
                expected,
                "{value:?}"
            );
        }
    }
    #[tokio::test]
    async fn sharing_art_client_rejects_redirects_bad_digests_encodings_and_size_claims() {
        use plurx_core::{
            secrets::CredentialKey,
            sharing_artwork::{artwork_expiry, ArtKind, ArtVariant, SourceArtReference},
            sharing_catalogue_details::CatalogueRevisionKey,
        };
        use sha2::{Digest, Sha256};
        let identity = SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 1,
        };
        let key = CredentialKey::from_bytes([1; 32]);
        let envelope =
            CatalogueRevisionKey::generate_sealed(&key, identity.clone()).expect("fixture key");
        let key = CatalogueRevisionKey::open(&key, identity.clone(), &envelope).expect("open");
        let now = plurxd_base::clock::clock_ms();
        let resource = key
            .issue_art(
                &SourceArtReference {
                    server_id: identity.server_id,
                    catalogue_epoch: identity.catalogue_epoch,
                    grant_id: Uuid::new_v4(),
                    library_id: SourceId::parse("1").expect("lib"),
                    item_id: SourceId::parse("1").expect("item"),
                    kind: ArtKind::Poster,
                    variant: ArtVariant::Original,
                    expires_at_ms: artwork_expiry(now).expect("expiry"),
                },
                now,
            )
            .expect("resource");
        for case in 0..8 {
            let (client, server) = tokio::io::duplex(32768);
            let server = tokio::spawn(async move {
                let service = hyper::service::service_fn(
                    move |request: Request<hyper::body::Incoming>| async move {
                        assert!(request.uri().path().starts_with("/sharing/v1/art/"));
                        assert!(request.headers().contains_key(header::AUTHORIZATION));
                        let bytes = Bytes::from_static(b"\x89PNG\r\n\x1a\ncontent");
                        let len = if case == 3 {
                            plurx_core::sharing_artwork::MAX_ART_BYTES + 1
                        } else {
                            bytes.len()
                        };
                        let response = Response::builder()
                            .status(if case == 1 {
                                StatusCode::TEMPORARY_REDIRECT
                            } else {
                                StatusCode::OK
                            })
                            .header(header::LOCATION, "https://outside.invalid/credential-sink")
                            .header(
                                "x-plurx-art-bytes",
                                if case == 7 {
                                    format!("0{len}")
                                } else {
                                    len.to_string()
                                },
                            )
                            .header(header::CONTENT_LENGTH, bytes.len().to_string())
                            .header(
                                header::CONTENT_ENCODING,
                                if case == 4 { "gzip" } else { "identity" },
                            )
                            .header(
                                header::CONTENT_TYPE,
                                if case == 5 {
                                    "image/svg+xml"
                                } else {
                                    "image/png"
                                },
                            )
                            .header(
                                "x-plurx-art-variant",
                                if case == 6 { "w300" } else { "original" },
                            )
                            .header(
                                "x-plurx-art-sha256",
                                if case == 2 {
                                    "a".repeat(64)
                                } else {
                                    hex::encode(Sha256::digest(&bytes))
                                },
                            )
                            .body(Full::new(bytes))
                            .expect("response");
                        Ok::<_, std::convert::Infallible>(response)
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(server), service)
                    .await;
            });
            let mut peer = PeerConnection::from_stream(client, "fixture.ts.net:32443".into())
                .await
                .expect("peer");
            let result = peer
                .artwork(
                    &plurx_core::sharing::new_secret().expect("credential"),
                    &resource,
                )
                .await;
            assert_eq!(result.is_ok(), case == 0, "closed binary case {case}");
            drop(peer);
            server.abort();
            let _ = server.await;
        }
    }
    #[tokio::test]
    async fn sharing_current_scope_client_uses_closed_control_response() {
        use plurx_core::sharing_catalogue_details::SourceScopeRequest;
        let credential = plurx_core::sharing::new_secret().expect("synthetic credential");
        let scope = SourceScopeRequest {
            server_id: uuid::Uuid::new_v4(),
            catalogue_epoch: uuid::Uuid::new_v4(),
            grant_id: uuid::Uuid::new_v4(),
            recipient_server_id: uuid::Uuid::new_v4(),
            libraries: Vec::new(),
            items: Vec::new(),
            files: Vec::new(),
        };
        for (payload, valid) in [
            (serde_json::json!({"authorized":true}), true),
            (serde_json::json!({"authorized":false}), true),
            (serde_json::json!({"authorized":1}), false),
            (
                serde_json::json!({"authorized":true,"path":"/private/injected"}),
                false,
            ),
        ] {
            let (mut peer, requests, server) = fixture(StatusCode::OK, payload).await;
            assert_eq!(peer.current_scope(&credential, &scope).await.is_ok(), valid);
            {
                let requests = requests.lock().expect("request log");
                assert_eq!(requests[0].0, "/sharing/v1/current-scope");
                assert!(requests[0].1);
                assert!(requests[0].2 < 32 * 1024);
            }
            drop(peer);
            server.abort();
            let _ = server.await;
        }
    }
    fn catalogue_item(id: &str) -> serde_json::Value {
        serde_json::json!({"item_id":id,"library_id":"12","parent_id":null,"kind":"movie","title":"Fixture","sort_title":"Fixture","year":null,"overview":"x".repeat(8192),"genres":[],"season_number":null,"episode_number":null})
    }
    #[tokio::test]
    async fn sharing_catalogue_client_bounds_closed_records_and_encodes_queries() {
        let credential = plurx_core::sharing::new_secret().expect("synthetic catalogue fixture");
        for (payload, valid) in [
            (
                serde_json::json!({"item":catalogue_item("9007199254740993"),"files":[]}),
                true,
            ),
            (
                serde_json::json!({"item":catalogue_item("9007199254740993"),"files":[],"presentation":{"runtime_ms":7200000,"air_date":"2024-06-10","tmdb_id":"9007199254740993","imdb_id":"tt1234567","ratings":[{"source":"imdb","value":8.2,"scale":10,"votes":1200}]}}),
                true,
            ),
            (
                serde_json::json!({"item":catalogue_item("9007199254740993"),"files":[],"presentation":{"runtime_ms":7200000,"air_date":null,"tmdb_id":null,"imdb_id":null,"ratings":[{"source":"imdb","value":11.0,"scale":10}]}}),
                false,
            ),
            (
                serde_json::json!({"item":catalogue_item("2"),"files":[]}),
                false,
            ),
            (
                serde_json::json!({"item":catalogue_item("9007199254740993"),"files":[],"path":"/private/injected"}),
                false,
            ),
        ] {
            let (mut peer, requests, server) = fixture(StatusCode::OK, payload).await;
            assert_eq!(
                peer.catalogue_item(
                    &credential,
                    &SourceId::parse("9007199254740993").expect("large canonical item")
                )
                .await
                .is_ok(),
                valid
            );
            assert_eq!(
                requests.lock().expect("requests")[0].0,
                "/sharing/v1/items/9007199254740993?presentation=1"
            );
            drop(peer);
            server.abort();
            let _ = server.await;
        }
        for count in [64, 65] {
            let payload = serde_json::json!({"libraries":(1..=count).map(|id|serde_json::json!({"library_id":id.to_string(),"name":"Fixture","kind":"movies","anime":false})).collect::<Vec<_>>()});
            let (mut peer, _, server) = fixture(StatusCode::OK, payload).await;
            assert_eq!(
                peer.catalogue_libraries(&credential).await.is_ok(),
                count == 64
            );
            drop(peer);
            server.abort();
            let _ = server.await;
        }

        let payload = serde_json::json!({"items":(1..=25).map(|id|catalogue_item(&id.to_string())).collect::<Vec<_>>(),"next_cursor":null,"catalogue_revision":1,"scope_generation":1,"catalogue_generation":1});
        let (mut peer, requests, server) = fixture(StatusCode::OK, payload.clone()).await;
        let page = peer
            .catalogue_page(
                &credential,
                &SourceId::parse("12").expect("synthetic catalogue fixture"),
                None,
                PageQuery {
                    q: "A &雪/?",
                    cursor: Some("x+=/"),
                    limit: 60,
                    browse: None,
                },
            )
            .await
            .expect("synthetic catalogue fixture");
        assert_eq!(page.items.len(), 25);
        assert_eq!(
            requests.lock().expect("synthetic catalogue fixture")[0].0,
            "/sharing/v1/libraries/12/items?limit=60&q=A%20%26%E9%9B%AA%2F%3F&cursor=x%2B%3D%2F"
        );
        {
            // Browse v2 only when the caller chose it; title adds no sort key,
            // so title cursors keep their v1 digest.
            let v2 = serde_json::json!({"items":[catalogue_item("1")],"next_cursor":null,"catalogue_revision":1,"scope_generation":1,"catalogue_generation":1,"total":412});
            for (sort, expected) in [
                (
                    plurx_core::sharing_catalogue::CatalogueSort::Year,
                    "/sharing/v1/libraries/12/items?limit=60&q=&browse=2&sort=year",
                ),
                (
                    plurx_core::sharing_catalogue::CatalogueSort::Title,
                    "/sharing/v1/libraries/12/items?limit=60&q=&browse=2",
                ),
            ] {
                let (mut peer, requests, server) = fixture(StatusCode::OK, v2.clone()).await;
                let page = peer
                    .catalogue_page(
                        &credential,
                        &SourceId::parse("12").expect("ID"),
                        None,
                        PageQuery {
                            q: "",
                            cursor: None,
                            limit: 60,
                            browse: Some(sort),
                        },
                    )
                    .await
                    .expect("browse v2 page");
                assert_eq!(page.total, Some(412));
                assert_eq!(requests.lock().expect("requests")[0].0, expected);
                server.abort();
                let _ = server.await;
            }
        }
        assert!(matches!(
            peer.request::<serde_json::Value>(
                Method::GET,
                "/sharing/v1/grant",
                Some(&credential),
                None
            )
            .await,
            Err(PeerError::InvalidResponse)
        ));
        drop(peer);
        server.abort();
        let _ = server.await;
        for payload in [
            serde_json::json!({"items":[{"item_id":"2","item":null}]}),
            serde_json::json!({"items":[{"item_id":"1","item":catalogue_item("2")}]}),
            serde_json::json!({"items":[{"item_id":"1","item":null}],"path":"private"}),
            serde_json::json!({"items":[{"item_id":"01","item":null}]}),
            serde_json::json!({"items":[{"item_id":"1","item":null}],"padding":"x".repeat(CATALOGUE_RESPONSE_BYTES)}),
        ] {
            let (mut peer, _, server) = fixture(StatusCode::OK, payload).await;
            let batch = MetadataBatch {
                item_ids: vec![SourceId::parse("1").expect("synthetic catalogue fixture")],
            };
            assert!(matches!(
                peer.catalogue_batch(&credential, &batch).await,
                Err(PeerError::InvalidResponse)
            ));
            drop(peer);
            server.abort();
            let _ = server.await;
        }
    }
    #[tokio::test]
    async fn sharing_peer_identity_mismatch_and_redirect_never_send_capabilities() {
        let expected = SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 0,
        };
        for (server_id, epoch) in [
            (Uuid::new_v4(), expected.catalogue_epoch),
            (expected.server_id, Uuid::new_v4()),
        ] {
            let (mut peer,requests,server)=fixture(StatusCode::OK,serde_json::json!({"server_id":server_id,"catalogue_epoch":epoch,"name":"Fixture","protocol_min":1,"protocol_max":1})).await;
            assert!(matches!(
                peer.verify_identity(&expected).await,
                Err(PeerError::IdentityMismatch)
            ));
            assert_eq!(
                *requests.lock().expect("requests"),
                vec![("/sharing/v1/identity".into(), false, 0)]
            );
            drop(peer);
            server.abort();
            let _ = server.await;
        }
        let (mut peer, requests, server) = fixture(
            StatusCode::FOUND,
            serde_json::json!({"message":"do not follow"}),
        )
        .await;
        assert!(matches!(
            peer.verify_identity(&expected).await,
            Err(PeerError::Rejected(StatusCode::FOUND))
        ));
        assert_eq!(
            *requests.lock().expect("requests"),
            vec![("/sharing/v1/identity".into(), false, 0)]
        );
        drop(peer);
        server.abort();
        let _ = server.await;
    }
    #[tokio::test]
    async fn sharing_peer_bounded_error_body_allows_rotation_status_recovery() {
        let (mut peer, requests, server) = fixture(
            StatusCode::NOT_FOUND,
            serde_json::json!({"message":"opaque peer refusal"}),
        )
        .await;
        let credential = plurx_core::sharing::new_secret().expect("synthetic credential");
        let request = Uuid::new_v4();
        let grant = Uuid::new_v4();
        for _ in 0..2 {
            assert!(matches!(
                peer.rotation_status(&credential, request, grant).await,
                Err(PeerError::Rejected(StatusCode::NOT_FOUND))
            ));
        }
        {
            let requests = requests.lock().expect("requests");
            assert_eq!(requests.len(), 2);
            assert!(requests.iter().all(|(path, auth, body)| path
                == &format!("/sharing/v1/grant/rotation/{request}?grant_id={grant}")
                && *auth
                && *body == 0));
        }
        drop(peer);
        server.abort();
        let _ = server.await;
    }
}

// The receipt reads an exact socket's addresses, which only Unix exposes.
#[cfg(all(test, unix))]
mod driver_lifetime_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    type SockaddrBytes = [u8; std::mem::size_of::<libc::sockaddr_storage>()];
    /// The connected socket itself, not its descriptor number: its local and
    /// peer addresses. Other tests in this process run in parallel and may
    /// reopen the number once the client socket closes, so "the number is
    /// open" proves nothing. No other socket can carry this pair while the
    /// connection lives, because its peer is this test's unshared listener.
    /// The inode can't be used: Darwin reports 0 for every socket.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct SocketIdentity {
        local: (libc::socklen_t, SockaddrBytes),
        peer: (libc::socklen_t, SockaddrBytes),
    }
    type AddressCall =
        unsafe extern "C" fn(libc::c_int, *mut libc::sockaddr, *mut libc::socklen_t) -> libc::c_int;
    fn address(fd: i32, call: AddressCall) -> Option<(libc::socklen_t, SockaddrBytes)> {
        let mut bytes: SockaddrBytes = [0; std::mem::size_of::<libc::sockaddr_storage>()];
        let mut len = bytes.len() as libc::socklen_t;
        // SAFETY: the buffer is writable for `len` bytes, and the call
        // only reads the descriptor; it never closes or keeps it.
        let ok = unsafe { call(fd, bytes.as_mut_ptr().cast(), &mut len) } == 0;
        ok.then_some((len, bytes))
    }
    /// `None` once the descriptor no longer names a connected socket
    /// (closed, reused for a file, or reused for an unconnected socket).
    fn socket_identity(fd: i32) -> Option<SocketIdentity> {
        Some(SocketIdentity {
            local: address(fd, libc::getsockname)?,
            peer: address(fd, libc::getpeername)?,
        })
    }
    /// Whether `fd` still names `socket`'s open descriptor. A socket whose
    /// connection was reset or shut down stays open but loses its peer
    /// address, so a failed peer read counts as open when the local address
    /// still matches; only a closed or reused number counts as closed.
    fn still_names(fd: i32, socket: &SocketIdentity) -> bool {
        let Some(local) = address(fd, libc::getsockname) else {
            return false;
        };
        local == socket.local
            && address(fd, libc::getpeername).is_none_or(|peer| peer == socket.peer)
    }
    struct LifetimeReceipt {
        socket_fd: i32,
        socket: SocketIdentity,
        done: Mutex<Option<tokio::sync::oneshot::Sender<bool>>>,
    }
    impl Drop for LifetimeReceipt {
        fn drop(&mut self) {
            // No await/open/allocation separates the census from observing
            // the guard's actual Drop after the Hyper driver. The socket
            // has closed unless its number still names this exact socket.
            let closed = !still_names(self.socket_fd, &self.socket);
            if let Some(done) = self.done.get_mut().expect("receipt").take() {
                let _ = done.send(closed);
            }
        }
    }
    #[tokio::test]
    async fn source_peer_guard_survives_body_eof_and_drops_after_actual_socket_close() {
        use std::os::fd::AsRawFd;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let stream = tokio::net::TcpStream::connect(listener.local_addr().expect("address"))
            .await
            .expect("client");
        let fd = stream.as_raw_fd();
        let socket = socket_identity(fd).expect("connected client socket");
        let (server, _) = listener.accept().await.expect("server");
        let served = tokio::spawn(async move {
            hyper::server::conn::http1::Builder::new()
                .serve_connection(
                    TokioIo::new(server),
                    hyper::service::service_fn(|_| async {
                        Ok::<_, std::convert::Infallible>(axum::http::Response::new(Body::from(
                            "actual resource bytes",
                        )))
                    }),
                )
                .await
        });
        let (done, mut receipt) = tokio::sync::oneshot::channel();
        let lifetime: Arc<dyn Send + Sync> = Arc::new(LifetimeReceipt {
            socket_fd: fd,
            socket,
            done: Mutex::new(Some(done)),
        });
        let mut peer =
            PeerConnection::from_stream_with_lifetime(stream, "fixture".into(), Some(lifetime))
                .await
                .expect("driver");
        let response = peer
            .sender
            .send_request(
                Request::builder()
                    .uri("/")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(bytes.as_ref(), b"actual resource bytes");
        assert!(
            matches!(
                receipt.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "body EOF must retain driver guard"
        );
        // The census recognizes the live socket, so a closed verdict below
        // is the socket's own close, not a comparison that never matches.
        assert_eq!(socket_identity(fd), Some(socket), "socket open before drop");
        drop(peer);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), receipt)
                .await
                .expect("actual guard drop")
                .expect("receipt"),
            "socket descriptor must close before guard Drop"
        );
        assert!(tokio::time::timeout(Duration::from_secs(5), served)
            .await
            .expect("server closure")
            .expect("server task")
            .is_ok());
    }
    /// A parallel test that reopens the closed socket's number must not read
    /// as that socket still open. `dup2` onto the test's own number forces
    /// the reuse, which an open-descriptor check alone took for the socket.
    #[test]
    fn socket_identity_rejects_a_reused_descriptor_number() {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let connect = || std::net::TcpStream::connect(listener.local_addr().expect("address"));
        let fd = connect().expect("first socket").into_raw_fd();
        let first = socket_identity(fd).expect("connected socket");
        assert_eq!(socket_identity(fd), Some(first));
        let second = connect().expect("second socket");
        let file = std::fs::File::open("/dev/null").expect("file");
        for replacement in [second.as_raw_fd(), file.as_raw_fd()] {
            // SAFETY: `fd` is this test's own descriptor (released from its
            // stream above); dup2 closes what it named and reuses the number.
            assert_eq!(unsafe { libc::dup2(replacement, fd) }, fd);
            assert_ne!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, -1);
            assert_ne!(socket_identity(fd), Some(first));
            assert!(!still_names(fd, &first));
        }
        // SAFETY: still this test's own descriptor, closed exactly once.
        assert_eq!(unsafe { libc::close(fd) }, 0);
    }
}

/// Preserve only the closed typed Start code; peer prose never reaches B's UI.
/// This answer says nothing about whether an older invocation owns resources.
///
/// `budgeted` is `Some(Retry-After)` only for a Start that carried the
/// viewer's clock to a Source that advertised [`START_BUDGET_FEATURE`]: only
/// then are retryable answers decoded (a 429 as `Busy`, a typed 503
/// `startup_timeout` as `StartNotYet`, each with the bounded `Retry-After`
/// every peer wait uses), so every other Start keeps today's mapping.
/// The code a Source answers a passing live refusal with (a 503 with
/// `Retry-After`); see `shared_source_playback::live_refusal_retry`.
pub const SOURCE_LIVE_RETRY_CODE: &str = "sharing_source_retry";

/// Not `peer_status_refusal`: a Start's refusal carries typed bodies
/// (`startup_timeout`, `sharing_source_not_prepared`, the live-retry code) that
/// a status alone cannot classify, and only a budgeted Start, whose viewer
/// sent its clock, may be told to come back.
fn source_start_refusal(
    status: StatusCode,
    bytes: &[u8],
    budgeted: Option<Option<&HeaderValue>>,
) -> PeerError {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Refusal {
        code: String,
        message: String,
        /// Named only to a receiver that affirmed it reads one (AC-7).
        #[serde(default)]
        stage: Option<String>,
    }
    // A stage outside the closed set is dropped, never relayed: the code
    // alone still says why.
    let known_stage = |stage: Option<&str>| {
        let stage = stage?;
        crate::sharing::start_decode::SOURCE_START_STAGES
            .iter()
            .copied()
            .find(|known| *known == stage)
    };
    if let Some(retry_after) = budgeted {
        let retry_after_secs = peer_retry_after_secs(retry_after);
        if status == StatusCode::TOO_MANY_REQUESTS {
            return PeerError::Busy { retry_after_secs };
        }
        if status == StatusCode::SERVICE_UNAVAILABLE {
            if let Ok(refusal) = serde_json::from_slice::<Refusal>(bytes) {
                if refusal.message.len() <= 4096 {
                    if refusal.code == StartRetryCode::StartupTimeout.as_str() {
                        return PeerError::StartNotYet { retry_after_secs };
                    }
                    if refusal.code == StartRetryCode::SourceNotPrepared.as_str() {
                        return PeerError::StartNotPrepared { retry_after_secs };
                    }
                    // The Source's own answer for a refusal that passes on
                    // its own (a store renewal, a lost lease race, its body
                    // limit): the attempt lives on, and the same request id
                    // rejoins it, as a startup timeout does.
                    if refusal.code == SOURCE_LIVE_RETRY_CODE {
                        return PeerError::StartNotYet { retry_after_secs };
                    }
                }
            }
        }
    }
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        if let Ok(refusal) = serde_json::from_slice::<Refusal>(bytes) {
            if refusal.code == crate::sharing::start_decode::SHARING_START_DOLBY_VISION_UNSUPPORTED
                && refusal.message.len() <= 4096
            {
                return PeerError::DolbyVisionUnsupported;
            }
            if refusal.message.len() <= 4096 {
                if let Some(code) = crate::sharing::start_decode::SOURCE_START_REFUSAL_CODES
                    .iter()
                    .find(|code| **code == refusal.code)
                {
                    let stage = known_stage(refusal.stage.as_deref());
                    return PeerError::SourceRefused { code, stage };
                }
            }
        }
    }
    // Everything else ended this attempt. An answer may carry more fields
    // than a refusal of the title, so only its code and stage are read. The
    // log keeps the Source's own identifier even when this build has no name
    // for it; the error carries closed names only.
    let answer = serde_json::from_slice::<serde_json::Value>(bytes).ok();
    let source_code = answer
        .as_ref()
        .and_then(|value| value.get("code")?.as_str().map(str::to_owned))
        .filter(|code| {
            (1..=64).contains(&code.len())
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
        .unwrap_or_else(|| "unrecognized".to_owned());
    tracing::warn!(target: "plurx::sharing", operation = "start", stage = "source_refusal", error_class = "rejected", http_status = status.as_u16(), source_code = %source_code, "receiver Source exchange refused");
    let code = crate::sharing::start_decode::SOURCE_START_FAILURE_CODES
        .iter()
        .chain(crate::sharing::start_decode::SOURCE_START_REFUSAL_CODES)
        .copied()
        .find(|known| *known == source_code)
        .unwrap_or(crate::sharing::start_decode::SOURCE_START_UNRECOGNIZED);
    PeerError::SourceFailed {
        status,
        code,
        stage: known_stage(
            answer
                .as_ref()
                .and_then(|value| value.get("stage")?.as_str()),
        ),
    }
}

/// The one classification of a peer's non-success answer for every receiver
/// read and session operation (Start alone reads its typed bodies first, see
/// `source_start_refusal`). Any 429 is load, not an outage: busy, retried
/// after its `Retry-After` or the bounded default. A Source that cannot read
/// its own authority (fenced, in maintenance, renewing its store) answers 503
/// with `Retry-After`: unavailable for now, a session kept but no read waited
/// on, never a refusal that retires the receiver's session. Every other
/// non-success answer is a refusal.
fn peer_status_refusal(status: StatusCode, retry_after: Option<&HeaderValue>) -> PeerError {
    match (status, retry_after) {
        (StatusCode::SERVICE_UNAVAILABLE, Some(_)) => PeerError::Unavailable,
        (StatusCode::TOO_MANY_REQUESTS, retry_after) => PeerError::Busy {
            retry_after_secs: peer_retry_after_secs(retry_after),
        },
        _ => PeerError::Rejected(status),
    }
}

#[cfg(test)]
mod peer_status_refusal_tests {
    use super::*;
    #[test]
    fn a_source_outage_is_unavailable_and_a_plain_refusal_is_not() {
        let wait = HeaderValue::from_static("1");
        assert!(matches!(
            peer_status_refusal(StatusCode::SERVICE_UNAVAILABLE, Some(&wait)),
            PeerError::Unavailable
        ));
        assert!(matches!(
            peer_status_refusal(StatusCode::SERVICE_UNAVAILABLE, None),
            PeerError::Rejected(StatusCode::SERVICE_UNAVAILABLE)
        ));
        assert!(matches!(
            peer_status_refusal(StatusCode::GONE, Some(&wait)),
            PeerError::Rejected(StatusCode::GONE)
        ));
    }
}

#[cfg(test)]
mod source_start_refusal_tests {
    use super::*;
    /// A Source's typed live retry is a Start that lives on: the receiver
    /// rejoins it with the same request id. Unbudgeted, it stays a refusal.
    #[test]
    fn a_source_live_retry_rejoins_the_start() {
        let body = br#"{"code":"sharing_source_retry","message":"Shared playback is briefly unavailable"}"#;
        let wait = HeaderValue::from_static("1");
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, Some(Some(&wait))),
            PeerError::StartNotYet {
                retry_after_secs: 1
            }
        ));
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, None),
            PeerError::SourceFailed {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        ));
    }
    #[test]
    fn source_not_prepared_is_a_bounded_retry_only_for_budgeted_start() {
        let body = br#"{"code":"sharing_source_not_prepared","message":"Source has not prepared"}"#;
        let oversized_wait = HeaderValue::from_static("3600");
        let refusal = source_start_refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            body,
            Some(Some(&oversized_wait)),
        );
        assert!(matches!(
            refusal,
            PeerError::StartNotPrepared {
                retry_after_secs: PEER_BUSY_MAX_RETRY_AFTER_SECS
            }
        ));
        assert_eq!(
            StartRetry::from_peer(refusal),
            Some(StartRetry {
                code: StartRetryCode::SourceNotPrepared,
                retry_after_secs: PEER_BUSY_MAX_RETRY_AFTER_SECS,
            })
        );

        let missing_wait = source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, Some(None));
        assert!(matches!(
            StartRetry::from_peer(missing_wait),
            Some(StartRetry {
                code: StartRetryCode::SourceNotPrepared,
                retry_after_secs: PEER_BUSY_DEFAULT_RETRY_AFTER_SECS,
            })
        ));

        for (status, budgeted) in [
            (StatusCode::SERVICE_UNAVAILABLE, None),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(None)),
        ] {
            assert!(matches!(
                source_start_refusal(status, body, budgeted),
                PeerError::SourceFailed { status: rejected, .. } if rejected == status
            ));
        }
        let unknown_field =
            br#"{"code":"sharing_source_not_prepared","message":"pending","extra":true}"#;
        assert!(matches!(
            source_start_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                unknown_field,
                Some(Some(&oversized_wait)),
            ),
            PeerError::SourceFailed {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        ));
    }

    /// Avatar 6751 (2026-11-23): a Source refused the title with a typed 422
    /// and the receiver told its viewer "unresolved". A listed code is carried
    /// as itself; an unlisted one, or the same code on another status, is not.
    #[test]
    fn a_typed_source_refusal_of_the_title_is_carried_as_its_code() {
        let body = br#"{"code":"copy_range_input_limit","message":"Shared start is unavailable"}"#;
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, body, None),
            PeerError::SourceRefused {
                code: "copy_range_input_limit",
                stage: None,
            }
        ));
        // A Source that names its failing stage (AC-7) is decoded; a stage
        // outside the closed set is dropped and the code still relayed.
        let staged = br#"{"code":"source_declaration_unsupported","message":"x","stage":"growing.copy_head_caps"}"#;
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, staged, None),
            PeerError::SourceRefused {
                code: "source_declaration_unsupported",
                stage: Some("growing.copy_head_caps"),
            }
        ));
        let unknown_stage =
            br#"{"code":"source_declaration_unsupported","message":"x","stage":"not_a_stage"}"#;
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, unknown_stage, None),
            PeerError::SourceRefused {
                code: "source_declaration_unsupported",
                stage: None,
            }
        ));
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, None),
            PeerError::SourceFailed {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        ));
        let unknown = br#"{"code":"some_future_code","message":"x"}"#;
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, unknown, None),
            PeerError::SourceFailed {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
    }

    /// AC-10: an answer that ended the attempt keeps its closed code and
    /// stage as the receiver's reason. Unknown words, extra fields and prose
    /// never cross.
    #[test]
    fn a_source_failure_keeps_its_closed_code_and_stage() {
        let decoded = |status, body: &[u8]| match source_start_refusal(status, body, None) {
            PeerError::SourceFailed {
                status: kept,
                code,
                stage,
            } => {
                assert_eq!(kept, status);
                (code, stage)
            }
            other => panic!("{other:?}"),
        };
        let unavailable = StatusCode::SERVICE_UNAVAILABLE;
        for code in crate::sharing::start_decode::SOURCE_START_FAILURE_CODES {
            let body =
                serde_json::json!({"code": code, "message": "x", "stage": "activation_write"});
            assert_eq!(
                decoded(unavailable, body.to_string().as_bytes()),
                (*code, Some("activation_write"))
            );
        }
        assert_eq!(
            decoded(
                StatusCode::CONFLICT,
                br#"{"code":"source_rescan_required","message":"x","later":[1]}"#
            ),
            ("source_rescan_required", None)
        );
        assert_eq!(
            decoded(
                unavailable,
                br#"{"code":"sharing_start_unresolved","message":"x","stage":"not_a_stage"}"#
            ),
            ("sharing_start_unresolved", None)
        );
        for body in [
            &br#"{"code":"some_future_code","message":"x"}"#[..],
            &br#"{"message":"x"}"#[..],
            &b"<html>bad gateway</html>"[..],
        ] {
            assert_eq!(
                decoded(StatusCode::BAD_GATEWAY, body),
                (
                    crate::sharing::start_decode::SOURCE_START_UNRECOGNIZED,
                    None
                )
            );
        }
    }

    #[test]
    fn sharing_source_start_preserves_only_the_authenticated_dv_refusal_code() {
        let body =
            br#"{"code":"sharing_start_dolby_vision_unsupported","message":"source detail"}"#;
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, body, None),
            PeerError::DolbyVisionUnsupported
        ));
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, None),
            PeerError::SourceFailed {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        ));
        assert!(matches!(
            source_start_refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                br#"{"code":"something_else","message":"detail"}"#,
                None
            ),
            PeerError::SourceFailed {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
        assert!(matches!(
            source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, b"not json", None),
            PeerError::SourceFailed {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
    }

    /// S11, both directions of the Start wire. Retryable answers are decoded
    /// only for a Start that carried the viewer's clock; every other Start
    /// keeps today's mapping, whatever the Source answered.
    #[test]
    fn sharing_source_start_typed_retry_is_decoded_only_for_a_budgeted_start() {
        let not_yet = br#"{"code":"startup_timeout","message":"still preparing"}"#;
        let busy = br#"{"code":"sharing_capacity_busy","message":"busy"}"#;
        let two = HeaderValue::from_static("2");
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, not_yet, Some(Some(&two))),
            PeerError::StartNotYet {
                retry_after_secs: 2
            }
        ));
        // A missing or garbled wait takes the bounded peer default; a long
        // one is capped, as for every other peer wait.
        assert!(matches!(
            source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, not_yet, Some(None)),
            PeerError::StartNotYet {
                retry_after_secs: PEER_BUSY_DEFAULT_RETRY_AFTER_SECS
            }
        ));
        assert!(matches!(
            source_start_refusal(
                StatusCode::TOO_MANY_REQUESTS,
                busy,
                Some(Some(&HeaderValue::from_static("3600")))
            ),
            PeerError::Busy {
                retry_after_secs: PEER_BUSY_MAX_RETRY_AFTER_SECS
            }
        ));
        assert_eq!(
            StartRetry::from_peer(PeerError::StartNotYet {
                retry_after_secs: 1
            }),
            Some(StartRetry {
                code: StartRetryCode::StartupTimeout,
                retry_after_secs: 1
            })
        );
        assert_eq!(
            StartRetry::from_peer(PeerError::Busy {
                retry_after_secs: 2
            }),
            Some(StartRetry {
                code: StartRetryCode::Overloaded,
                retry_after_secs: 2
            })
        );
        // An unbudgeted Start (an older receiver's, or a client that sent no
        // clock) is exactly today's.
        for (status, body) in [
            (StatusCode::SERVICE_UNAVAILABLE, &not_yet[..]),
            (StatusCode::TOO_MANY_REQUESTS, &busy[..]),
        ] {
            assert!(matches!(
                source_start_refusal(status, body, None),
                PeerError::SourceFailed { status: rejected, .. } if rejected == status
            ));
        }
        // Budgeted but not retryable: another 503 code, or prose that is not
        // the closed shape.
        for body in [
            &br#"{"code":"sharing_start_deadline","message":"x"}"#[..],
            &br#"{"code":"startup_timeout","message":"x","extra":1}"#[..],
            &b"not json"[..],
        ] {
            assert!(
                matches!(
                    source_start_refusal(StatusCode::SERVICE_UNAVAILABLE, body, Some(Some(&two))),
                    PeerError::SourceFailed {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        ..
                    }
                ),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    /// S11 handshake: an older Source's identity (no `features`) decodes and
    /// is not budget-capable; a newer one's decodes and is. The newer field is
    /// additive, so an older receiver's decoder (no `deny_unknown_fields`)
    /// reads the newer identity unchanged.
    #[test]
    fn sharing_identity_start_budget_feature_decodes_in_both_directions() {
        let server = uuid::Uuid::new_v4();
        let epoch = uuid::Uuid::new_v4();
        let old = serde_json::json!({"server_id":server,"catalogue_epoch":epoch,"name":"Old","protocol_min":1,"protocol_max":1});
        let mut new = old.clone();
        new["features"] = serde_json::json!([START_BUDGET_FEATURE]);
        let old: Identity = serde_json::from_value(old).expect("older Source identity");
        assert!(!old.supports(START_BUDGET_FEATURE));
        let decoded: Identity = serde_json::from_value(new.clone()).expect("newer identity");
        assert!(decoded.supports(START_BUDGET_FEATURE));
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OlderReceiverIdentity {
            #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
            server_id: uuid::Uuid,
            #[serde(deserialize_with = "plurx_core::sharing::canonical_uuid")]
            catalogue_epoch: uuid::Uuid,
            name: String,
            protocol_min: u8,
            protocol_max: u8,
        }
        let older: OlderReceiverIdentity =
            serde_json::from_value(new).expect("an older receiver reads the newer identity");
        assert_eq!(older.server_id, server);
    }
}

#[cfg(feature = "test-support")]
pub mod test_support {
    use super::{HeaderValue, PeerError, StatusCode};

    pub const PEER_BUSY_DEFAULT_RETRY_AFTER_SECS: u64 = super::PEER_BUSY_DEFAULT_RETRY_AFTER_SECS;

    pub fn peer_status_refusal(status: StatusCode, retry_after: Option<&HeaderValue>) -> PeerError {
        super::peer_status_refusal(status, retry_after)
    }

    pub fn source_start_refusal(
        status: StatusCode,
        body: &[u8],
        budgeted: Option<Option<&HeaderValue>>,
    ) -> PeerError {
        super::source_start_refusal(status, body, budgeted)
    }
}

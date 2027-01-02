//! Two independent, single-flight dials per import and exact approved route.
//! The cache owns only verified h2 senders. No credentials or grant decisions
//! survive a request. A failed stream is never replayed here.
use super::*;
use hyper::client::conn::{http1, http2};
use std::future::Future;
use std::{
    pin::Pin,
    sync::{Mutex, Weak},
    task::{Context, Poll},
    time::Instant,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub const PERSISTENT_CHANNEL_FEATURE: &str = "persistent_channel_v1";
pub const REQUEST_BUDGET_FEATURE: &str = "request_budget_v1";
pub const REQUEST_BUDGET_HEADER: &str = "x-plurx-budget-ms";
type Guard = Arc<dyn Send + Sync>;
type DialGuard = Mutex<Option<Guard>>;

// A single-use socket keeps the caller's guard until physical close.
// On promotion to the shared pool each stream holds its own guard. No
// session may keep another session's retirement waiting on its body.
pub(super) struct Wire<T> {
    stream: T,
    _dial: Arc<DialGuard>,
}
impl<T> Wire<T> {
    pub(super) fn wrap(stream: T, lifetime: Option<Guard>) -> (Self, Weak<DialGuard>) {
        let dial = Arc::new(Mutex::new(lifetime));
        let weak = Arc::downgrade(&dial);
        (
            Self {
                stream,
                _dial: dial,
            },
            weak,
        )
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for Wire<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for Wire<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        b: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
type Task = tokio::task::JoinHandle<Result<(), hyper::Error>>;
pub(super) struct Driver {
    task: Task,
    dial: Weak<DialGuard>,
}
impl Driver {
    pub(super) fn new(task: Task, dial: Weak<DialGuard>) -> Self {
        Self { task, dial }
    }
    fn promote(&self) -> Result<(), PeerError> {
        let dial = self.dial.upgrade().ok_or(PeerError::Unavailable)?;
        dial.lock().expect("dial guard").take();
        Ok(())
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// Dropping a pending send at its deadline is a failed head even if
// the kernel hasn't reported a reset. An earlier drop (e.g. a seek)
// cancels just the stream and leaves its healthy siblings reusable.
struct HeadWatch<'a> {
    failed: &'a tokio_util::sync::CancellationToken,
    deadline: Option<Instant>,
}
impl HeadWatch<'_> {
    fn finish<T>(mut self, result: Result<T, hyper::Error>) -> Result<T, hyper::Error> {
        self.deadline = None;
        if result.is_err() {
            self.failed.cancel();
        }
        result
    }
}
impl Drop for HeadWatch<'_> {
    fn drop(&mut self) {
        if self
            .deadline
            .is_some_and(|end| tokio::time::Instant::now() >= end.into())
        {
            self.failed.cancel();
        }
    }
}

enum Transport {
    One(http1::SendRequest<Body>),
    Two(
        http2::SendRequest<Body>,
        tokio_util::sync::CancellationToken,
    ),
}
pub(super) struct PeerSender {
    tx: Transport,
    deadline: Option<Instant>,
    budget: Option<(Instant, Duration)>,
    authenticated: Option<Arc<Mutex<Option<Instant>>>>,
}
impl PeerSender {
    pub(super) fn h1(tx: http1::SendRequest<Body>) -> Self {
        Self {
            tx: Transport::One(tx),
            deadline: None,
            budget: None,
            authenticated: None,
        }
    }
    pub(super) fn h2(tx: http2::SendRequest<Body>) -> Self {
        Self {
            tx: Transport::Two(tx, Default::default()),
            deadline: None,
            budget: None,
            authenticated: None,
        }
    }
    pub(super) fn head_deadline(&mut self, max: Duration) -> tokio::time::Instant {
        let local = tokio::time::Instant::now() + max;
        if let Some(deadline) = &mut self.deadline {
            *deadline = (*deadline).min(local.into_std());
            return (*deadline).into();
        }
        local
    }
    pub(super) async fn ready(&mut self) -> Result<(), hyper::Error> {
        match &mut self.tx {
            Transport::One(tx) => tx.ready().await,
            Transport::Two(tx, failed) => {
                let watch = HeadWatch {
                    failed,
                    deadline: self.deadline,
                };
                watch.finish(tx.ready().await)
            }
        }
    }
    pub(super) async fn send_request(
        &mut self,
        mut req: Request<Body>,
    ) -> Result<axum::http::Response<hyper::body::Incoming>, PeerError> {
        if let Some((deadline, rtt)) = self.budget {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .saturating_sub(rtt);
            let ms = u32::try_from(remaining.as_millis()).map_err(|_| PeerError::Unavailable)?;
            if ms == 0 {
                return Err(PeerError::Unavailable);
            }
            req.headers_mut()
                .insert(REQUEST_BUDGET_HEADER, HeaderValue::from(ms));
        }
        let response = match &mut self.tx {
            Transport::One(tx) => tx.send_request(req).await,
            Transport::Two(tx, failed) => {
                // h2 requires :scheme and :authority. Only the pinned Host
                // chosen at dial time can supply the authority.
                let host = req
                    .headers_mut()
                    .remove(header::HOST)
                    .ok_or(PeerError::InvalidResponse)?;
                let uri = axum::http::Uri::builder()
                    .scheme("https")
                    .authority(host.to_str().map_err(|_| PeerError::InvalidResponse)?)
                    .path_and_query(
                        req.uri()
                            .path_and_query()
                            .ok_or(PeerError::InvalidResponse)?
                            .clone(),
                    )
                    .build()
                    .map_err(|_| PeerError::InvalidResponse)?;
                *req.uri_mut() = uri;
                *req.version_mut() = axum::http::Version::HTTP_2;
                let watch = HeadWatch {
                    failed,
                    deadline: self.deadline,
                };
                watch.finish(tx.send_request(req).await)
            }
        }
        .map_err(|_| PeerError::Unavailable)?;
        if let Some(last) = &self.authenticated {
            *last.lock().expect("authenticated response") = Some(Instant::now());
        }
        Ok(response)
    }
}
impl PeerConnection {
    pub(super) async fn finish_one_shot(&mut self) {
        if let Some(driver) = Arc::get_mut(&mut self.connection) {
            driver.task.abort();
            let _ = (&mut driver.task).await;
        }
    }
    fn stream(&self) -> Option<Self> {
        let Transport::Two(tx, failed) = &self.sender.tx else {
            return None;
        };
        if failed.is_cancelled() || tx.is_closed() || self.connection.task.is_finished() {
            return None;
        }
        Some(Self {
            sender: PeerSender {
                tx: Transport::Two(tx.clone(), failed.clone()),
                deadline: None,
                budget: None,
                authenticated: None,
            },
            connection: self.connection.clone(),
            host: self.host.clone(),
            verified_endpoint: self.verified_endpoint.clone(),
            receiver_presentation_affirmed: self.receiver_presentation_affirmed,
            persistence: self.persistence,
            contact: None,
            _request_guard: None,
        })
    }
}

#[derive(Default)]
pub struct SourceChannels(Mutex<Vec<Weak<SourceChannel>>>);
impl SourceChannels {
    pub fn get(
        &self,
        import: Uuid,
        endpoint: &Endpoint,
        expected: SharingIdentity,
        egress: PinnedEgress,
    ) -> Arc<SourceChannel> {
        let mut channels = self.0.lock().expect("Source routes");
        channels.retain(|weak| weak.strong_count() > 0);
        if let Some(existing) = channels.iter().filter_map(Weak::upgrade).find(|channel| {
            channel.import == import
                && &channel.endpoint == endpoint
                && channel.expected == expected
                && channel.egress == egress
        }) {
            return existing;
        }
        let channel = Arc::new(SourceChannel {
            import,
            endpoint: endpoint.clone(),
            expected,
            egress,
            control: Default::default(),
            media: Default::default(),
            authenticated: Default::default(),
        });
        channels.push(Arc::downgrade(&channel));
        channel
    }
}

struct Verified {
    peer: PeerConnection,
    identity: Identity,
    rtt: Duration,
}
#[derive(Default)]
struct ChannelState {
    single_use: bool,
    cached: Option<Verified>,
}
type Slot = tokio::sync::Mutex<ChannelState>;
pub struct SourceChannel {
    import: Uuid,
    endpoint: Endpoint,
    expected: SharingIdentity,
    egress: PinnedEgress,
    control: Slot,
    media: Slot,
    authenticated: Arc<Mutex<Option<Instant>>>,
}
impl PeerEgress for SourceChannel {
    fn peer_egress(&self) -> PinnedEgress {
        self.egress.clone()
    }
}
#[derive(Clone)]
pub struct ChannelRequest<'a> {
    pub guard: Guard,
    pub stop: &'a tokio_util::sync::CancellationToken,
    pub deadline: Instant,
}
impl SourceChannel {
    pub fn last_authenticated_at(&self) -> Option<Instant> {
        *self.authenticated.lock().expect("authenticated response")
    }
    async fn dial(&self, guard: Guard) -> Result<Verified, PeerError> {
        let mut peer = PeerConnection::connect_pinned_with_lifetime(
            self,
            std::slice::from_ref(&self.endpoint),
            Some(guard),
        )
        .await?;
        let before = Instant::now();
        let identity = peer.verify_identity(&self.expected).await?;
        Ok(Verified {
            peer,
            identity,
            rtt: before.elapsed(),
        })
    }
    async fn open(
        &self,
        slot: &Slot,
        req: ChannelRequest<'_>,
    ) -> Result<(PeerConnection, Identity), PeerError> {
        let deadline = req.deadline.min(Instant::now() + Duration::from_secs(5));
        tokio::time::timeout_at(
            deadline.into(),
            self.acquire(slot, req, |guard| self.dial(guard)),
        )
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    async fn acquire<F: Future<Output = Result<Verified, PeerError>>>(
        &self,
        slot: &Slot,
        req: ChannelRequest<'_>,
        dial: impl FnOnce(Guard) -> F,
    ) -> Result<(PeerConnection, Identity), PeerError> {
        let mut state = slot.lock().await;
        if req.stop.is_cancelled() || Instant::now() >= req.deadline {
            return Err(PeerError::Unavailable);
        }
        let (mut peer, identity, rtt) = if let Some((peer, v)) = state
            .cached
            .as_ref()
            .and_then(|v| Some((v.peer.stream()?, v)))
        {
            (peer, v.identity.clone(), v.rtt)
        } else {
            state.cached.take();
            // Only the initial capability probe and persistent reconnect
            // are single-flight. Legacy dials run in parallel as before.
            let mut locked = if state.single_use {
                drop(state);
                None
            } else {
                Some(state)
            };
            let Verified {
                peer,
                identity,
                rtt,
            } = dial(req.guard.clone()).await?;
            let sender = identity
                .supports(PERSISTENT_CHANNEL_FEATURE)
                .then(|| peer.stream())
                .flatten();
            if let Some(sender) = sender {
                // An upgraded legacy peer can become reusable. Do not
                // replace a sibling that won this race.
                let mut state = match locked.take() {
                    Some(state) => state,
                    None => slot.lock().await,
                };
                if state.cached.is_none() && !req.stop.is_cancelled() {
                    peer.connection.promote()?;
                    state.single_use = false;
                    state.cached = Some(Verified {
                        peer: sender,
                        identity: identity.clone(),
                        rtt,
                    });
                }
            } else if let Some(mut state) = locked {
                state.single_use = true;
            }
            (peer, identity, rtt)
        };
        peer.persistence = identity.supports(persistence::FEATURE);
        peer._request_guard = Some(req.guard);
        peer.sender.deadline = Some(req.deadline);
        if identity.supports(REQUEST_BUDGET_FEATURE) {
            peer.sender.budget = Some((req.deadline, rtt.max(Duration::from_millis(1))));
        }
        peer.sender.authenticated = Some(self.authenticated.clone());
        Ok((peer, identity))
    }
    pub async fn media(
        &self,
        request: ChannelRequest<'_>,
    ) -> Result<(PeerConnection, Identity), PeerError> {
        self.open(&self.media, request).await
    }
    pub async fn status(&self, request: ChannelRequest<'_>) -> Result<PeerConnection, PeerError> {
        self.control(request).await
    }
    pub async fn control(&self, request: ChannelRequest<'_>) -> Result<PeerConnection, PeerError> {
        self.open(&self.control, request)
            .await
            .map(|(peer, _)| peer)
    }
}
/// Only a failed acquisition lacks a responding stream. An authenticated
/// response belongs to its own stream, even across a rolling upgrade.
#[derive(Debug)]
pub enum ResourceFailure {
    Acquisition(PeerError),
    Response { negotiated: bool, error: PeerError },
}

#[derive(Clone)]
pub struct ChannelResource<'a> {
    pub request: ChannelRequest<'a>,
    pub credential: &'a Secret,
    pub viewer: &'a str,
    pub session: &'a SourcePeerSession,
    pub known: &'a SourcePeerLineage,
    pub resource: &'a plurx_core::sharing_resources::SharingHlsResource,
    pub range: Option<ResourceRange>,
}

impl SourceChannel {
    /// Return only the validated representation and its bounded incoming body.
    /// Older Sources keep the status preflight and a single-use media driver.
    pub async fn resource(
        &self,
        input: ChannelResource<'_>,
    ) -> Result<(playback::SourceResourceHead, Body), PeerError> {
        self.resource_with_origin(input)
            .await
            .map_err(|failure| match failure {
                ResourceFailure::Acquisition(error)
                | ResourceFailure::Response {
                    negotiated: false,
                    error,
                }
                | ResourceFailure::Response {
                    error: error @ (PeerError::LiveRetry(_) | PeerError::LiveTerminal(_)),
                    ..
                } => error,
                ResourceFailure::Response { .. } => PeerError::Unavailable,
            })
    }

    /// Retain the answering stream's negotiation for the Receiver. Only
    /// acquisition failures may use the owner's previous negotiation.
    pub async fn resource_with_origin(
        &self,
        input: ChannelResource<'_>,
    ) -> Result<(playback::SourceResourceHead, Body), ResourceFailure> {
        let (peer, identity) = self
            .media(input.request.clone())
            .await
            .map_err(ResourceFailure::Acquisition)?;
        if !identity.supports(PERSISTENT_CHANNEL_FEATURE) {
            let mut status = self
                .status(input.request)
                .await
                .map_err(ResourceFailure::Acquisition)?;
            let negotiated = status.answer_persistence();
            status
                .file_status(input.credential, input.viewer, input.session, input.known)
                .await
                .map_err(|error| ResourceFailure::Response { negotiated, error })?;
        }
        let supports_range =
            identity.supports(RESOURCE_RANGE_FEATURE) && ResourceRange::allowed(input.resource);
        let negotiated = peer.answer_persistence();
        let (mut head, body) = peer
            .resource_parts(
                input.credential,
                input.viewer,
                input.session,
                input.known,
                input.resource,
                input.range.filter(|_| supports_range),
            )
            .await
            .map_err(|error| ResourceFailure::Response { negotiated, error })?;
        head.supports_range = supports_range;
        Ok((head, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, Response};
    use hyper_util::rt::TokioExecutor;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    fn route() -> Arc<SourceChannel> {
        SourceChannels::default().get(
            Uuid::new_v4(),
            &Endpoint {
                ipv4: "100.64.0.1".parse().expect("fixture IP"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 443,
                spki_sha256: "a".repeat(64),
            },
            SharingIdentity {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                created_at_ms: 0,
            },
            PinnedEgress::Interface("fixture".into()),
        )
    }
    async fn fixture(
        channel: &SourceChannel,
        guard: Guard,
        headers: HeaderMap,
        requests: Arc<AtomicUsize>,
        features: &[&str],
    ) -> Result<Verified, PeerError> {
        // Delay every byte, including SETTINGS, WINDOW_UPDATE, HEADERS and
        // DATA. Pipeline writes so multiple frames in flight share a hop.
        async fn delay(reader: impl AsyncRead + Unpin, writer: impl AsyncWrite + Unpin) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (tx, mut rx) = tokio::sync::mpsc::channel(16);
            let read = async move {
                let mut reader = reader;
                let mut buf = vec![0; 16 * 1024];
                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let due = tokio::time::Instant::now() + Duration::from_millis(40);
                    if tx.send((due, buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            };
            let write = async move {
                let mut writer = writer;
                while let Some((due, bytes)) = rx.recv().await {
                    tokio::time::sleep_until(due).await;
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(read, write);
        }
        let (client, receiver_end) = tokio::io::duplex(128 * 1024);
        let (source_end, server) = tokio::io::duplex(128 * 1024);
        tokio::spawn(async move {
            let (up, down) = tokio::io::split(receiver_end);
            let (back, out) = tokio::io::split(source_end);
            tokio::join!(delay(up, out), delay(back, down));
        });
        let identity = serde_json::json!({
            "server_id": channel.expected.server_id,
            "catalogue_epoch": channel.expected.catalogue_epoch,
            "name": "test",
            "protocol_min": 1,
            "protocol_max": 1,
            "features": features
        })
        .to_string();
        tokio::spawn(async move {
            let service =
                hyper::service::service_fn(move |request: Request<hyper::body::Incoming>| {
                    requests.fetch_add(1, Ordering::SeqCst);
                    let identity = identity.clone();
                    let headers = headers.clone();
                    async move {
                        if request.uri().path() == "/stall" {
                            std::future::pending::<()>().await;
                        }
                        let reply = if request.uri().path() == "/sharing/v1/identity" {
                            assert!(!request.headers().contains_key(REQUEST_BUDGET_HEADER));
                            Response::new(Body::from(identity))
                        } else {
                            assert!(request.uri().path().ends_with("/resources"));
                            if headers.contains_key("fixture-refusal") {
                                let affirmed = request.headers().contains_key(persistence::HEADER);
                                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                                let input: serde_json::Value =
                                    serde_json::from_slice(&bytes).unwrap();
                                assert_eq!(
                                    input.get("range").is_some(),
                                    headers["fixture-refusal"] == "range"
                                );
                                let mut response = Response::new(Body::from("plain failure"));
                                *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                                assert_eq!(affirmed, headers.contains_key("fixture-persistence"));
                                return Ok(response);
                            }
                            assert_eq!(request.headers()[persistence::HEADER], "v1");
                            let budget = request.headers()[REQUEST_BUDGET_HEADER]
                                .to_str()
                                .expect("ASCII budget")
                                .parse::<u32>()
                                .expect("remaining milliseconds");
                            assert!((1..=7920).contains(&budget));
                            let bytes = request
                                .into_body()
                                .collect()
                                .await
                                .expect("resource request")
                                .to_bytes();
                            let input: serde_json::Value =
                                serde_json::from_slice(&bytes).expect("resource JSON");
                            let mut response = Response::new(Body::from(vec![7u8; 8192]));
                            *response.headers_mut() = headers;
                            if let Some(range) = input.get("range") {
                                assert_eq!(range["start"], 8192);
                                assert_eq!(range["end"], 16383);
                                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                                response.headers_mut().insert(
                                    header::CONTENT_RANGE,
                                    HeaderValue::from_static("bytes 8192-16383/16384"),
                                );
                            }
                            response
                        };
                        Ok::<_, std::convert::Infallible>(reply)
                    }
                });
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(server), service)
                .await;
        });
        let mut peer = PeerConnection::handshake(
            client,
            "source.fixture.ts.net:443".into(),
            Some(guard),
            true,
        )
        .await?;
        peer.verified_endpoint = Some(channel.endpoint.clone());
        let started = tokio::time::Instant::now();
        let identity = peer.verify_identity(&channel.expected).await?;
        Ok(Verified {
            peer,
            identity,
            rtt: started.elapsed(),
        })
    }

    #[tokio::test(start_paused = true)]
    async fn shared_review_resource_uses_responding_slot_including_reopens() {
        for negotiated in [false, true] {
            for reopen in [false, true] {
                let channel = route();
                let calls = Arc::new(AtomicUsize::new(0));
                let stop = CancellationToken::new();
                let req = || ChannelRequest {
                    guard: Arc::new(()),
                    stop: &stop,
                    deadline: Instant::now() + Duration::from_secs(8),
                };
                let features = |v1| {
                    let mut list = vec![PERSISTENT_CHANNEL_FEATURE, RESOURCE_RANGE_FEATURE];
                    if v1 {
                        list.push(persistence::FEATURE);
                    }
                    list
                };
                let mut headers = HeaderMap::new();
                headers.insert(
                    "fixture-refusal",
                    if reopen { "range" } else { "full" }.parse().unwrap(),
                );
                if negotiated {
                    headers.insert("fixture-persistence", "v1".parse().unwrap());
                }
                let media = features(negotiated);
                let control = features(!negotiated);
                channel
                    .acquire(&channel.media, req(), |g| {
                        fixture(&channel, g, headers, calls.clone(), &media)
                    })
                    .await
                    .unwrap();
                let (other, _) = channel
                    .acquire(&channel.control, req(), |g| {
                        fixture(&channel, g, HeaderMap::new(), calls.clone(), &control)
                    })
                    .await
                    .unwrap();
                assert_ne!(other.answer_persistence(), negotiated);
                let (session, known, _, _) = playback::resource_tests::fixture();
                let resource =
                    plurx_core::sharing_resources::SharingHlsResource::parse("seg00001.m4s")
                        .unwrap();
                let result = channel
                    .resource_with_origin(ChannelResource {
                        request: req(),
                        credential: &Secret::from_cleartext("fixture"),
                        viewer: &"b".repeat(64),
                        session: &session,
                        known: &known,
                        resource: &resource,
                        range: reopen.then_some(ResourceRange {
                            start: 8192,
                            end: Some(16383),
                        }),
                    })
                    .await;
                let Err(ResourceFailure::Response {
                    negotiated: actual,
                    error,
                }) = result
                else {
                    panic!("expected response failure")
                };
                assert_eq!(actual, negotiated);
                if negotiated {
                    assert!(matches!(error, PeerError::LiveRetry(_)));
                } else {
                    assert!(matches!(
                        error,
                        PeerError::Rejected(StatusCode::SERVICE_UNAVAILABLE)
                    ));
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn channel_established_segment_uses_one_round_trip_at_80ms() {
        let channel = route();
        let calls = Arc::new(AtomicUsize::new(0));
        let stop = CancellationToken::new();
        let req = || ChannelRequest {
            guard: Arc::new(()),
            stop: &stop,
            deadline: Instant::now() + Duration::from_secs(8),
        };
        let (session, known, _, mut headers) = playback::resource_tests::fixture();
        let resource = plurx_core::sharing_resources::SharingHlsResource::parse("seg00001.m4s")
            .expect("segment");
        headers.insert(
            "cinemashare-resource",
            resource.as_str().parse().expect("resource header"),
        );
        headers.insert(
            header::CONTENT_TYPE,
            "video/iso.segment".parse().expect("MIME header"),
        );
        let features = [
            PERSISTENT_CHANNEL_FEATURE,
            REQUEST_BUDGET_FEATURE,
            RESOURCE_RANGE_FEATURE,
            persistence::FEATURE,
        ];
        let released = CancellationToken::new();
        let initial = ChannelRequest {
            guard: Arc::new(released.clone().drop_guard()),
            ..req()
        };
        let (media, _) = channel
            .acquire(&channel.media, initial, |guard| {
                fixture(&channel, guard, headers, calls.clone(), &features)
            })
            .await
            .expect("verified media");
        let (control, _) = channel
            .acquire(&channel.control, req(), |guard| {
                fixture(&channel, guard, HeaderMap::new(), calls.clone(), &features)
            })
            .await
            .expect("verified control");
        assert!(media.answer_persistence() && control.answer_persistence());
        assert!(!Arc::ptr_eq(&media.connection, &control.connection));
        // A sibling stream may outlive the dialer's session indefinitely.
        let (sibling, _) = channel.media(req()).await.expect("sibling stream");
        assert!(Arc::ptr_eq(&media.connection, &sibling.connection));
        assert!(!released.is_cancelled());
        drop((media, control));
        assert!(released.is_cancelled(), "sibling cannot pin retired owner");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        for i in 1..=3 {
            let start = tokio::time::Instant::now();
            let (head, mut body) = channel
                .resource(ChannelResource {
                    request: req(),
                    credential: &Secret::from_cleartext("fixture"),
                    viewer: &"b".repeat(64),
                    session: &session,
                    known: &known,
                    resource: &resource,
                    range: (i == 3).then_some(ResourceRange {
                        start: 8192,
                        end: Some(16383),
                    }),
                })
                .await
                .expect("resource answer");
            assert!(head.supports_range);
            assert_eq!(
                head.clone()
                    .with_body(Body::empty())
                    .content_range
                    .is_some(),
                i == 3
            );
            let frame = body
                .frame()
                .await
                .expect("first frame")
                .expect("successful frame")
                .into_data()
                .expect("media payload");
            assert!(!frame.is_empty());
            assert!(
                (Duration::from_millis(80)..=Duration::from_millis(160)).contains(&start.elapsed())
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                2 + i,
                "no identity or status preflight"
            );
            assert!(channel.last_authenticated_at().is_some());
        }
        drop(sibling);
    }

    #[tokio::test(start_paused = true)]
    async fn channel_stalled_head_forces_fresh_dial_without_replaying() {
        let channel = route();
        let stop = CancellationToken::new();
        let req = || ChannelRequest {
            guard: Arc::new(()),
            stop: &stop,
            deadline: Instant::now() + Duration::from_secs(8),
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let features = [PERSISTENT_CHANNEL_FEATURE];
        let connect = |guard| fixture(&channel, guard, HeaderMap::new(), calls.clone(), &features);
        let (original, _) = channel
            .acquire(&channel.media, req(), connect)
            .await
            .expect("dial");
        // First a viewer aborts at 200ms, well before the head deadline.
        // The next open must reuse that socket. Only its real timeout
        // should cause the following open to dial again.
        for head_cap in [Duration::from_secs(8), Duration::from_millis(200)] {
            let (mut cached, _) = channel
                .acquire(&channel.media, req(), connect)
                .await
                .expect("reuse");
            assert!(Arc::ptr_eq(&original.connection, &cached.connection));
            let request = Request::builder()
                .uri("/stall")
                .header(header::HOST, &cached.host)
                .body(Body::empty())
                .expect("stall request");
            let deadline = cached.sender.head_deadline(head_cap);
            let abort = tokio::time::Instant::now() + Duration::from_millis(200);
            assert!(tokio::time::timeout_at(
                deadline.min(abort),
                cached.sender.send_request(request)
            )
            .await
            .is_err());
        }
        let (fresh, _) = channel
            .acquire(&channel.media, req(), connect)
            .await
            .expect("redial");
        assert!(!Arc::ptr_eq(&original.connection, &fresh.connection));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "two identities, one aborted request and one expired request"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn channel_unadvertised_transport_is_never_cached_or_sent_a_budget() {
        let channel = route();
        let stop = CancellationToken::new();
        let req = ChannelRequest {
            guard: Arc::new(()),
            stop: &stop,
            deadline: Instant::now() + Duration::from_secs(8),
        };
        let (peer, _) = channel
            .acquire(&channel.media, req.clone(), |guard| {
                fixture(&channel, guard, HeaderMap::new(), Default::default(), &[])
            })
            .await
            .expect("legacy peer");
        assert!(!peer.answer_persistence());
        assert!(peer.sender.budget.is_none());
        assert!(channel.media.lock().await.cached.is_none());
        // Both subsequent dials must reach the barrier while in flight.
        let barrier = tokio::sync::Barrier::new(2);
        let dial = |_| async {
            barrier.wait().await;
            Err(PeerError::Unavailable)
        };
        let both = async {
            tokio::join!(
                channel.acquire(&channel.media, req.clone(), dial),
                channel.acquire(&channel.media, req.clone(), dial)
            )
        };
        let (first, second) = tokio::time::timeout(Duration::from_secs(1), both)
            .await
            .expect("legacy dials proceed concurrently");
        assert!(first.is_err() && second.is_err());
    }
}

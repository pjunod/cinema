use super::*;
use crate::http::hls::PreparedSourcePlaybackResponse;
use http_body_util::BodyExt;
use plurx_core::{
    domain::{LibraryKind, NewLibrary},
    sharing::*,
};
use tower::ServiceExt;

static BODY_FIXTURES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
use bytes::Bytes;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
// Wraps the production Bytes without copying, so the writer's queue still
// holds whatever the response attached to them (artwork leases).
struct PayloadOwner {
    bytes: Bytes,
    dropped: Arc<AtomicBool>,
}
impl AsRef<[u8]> for PayloadOwner {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
impl Drop for PayloadOwner {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}
struct TrackedBody {
    inner: Body,
    body_dropped: Arc<AtomicBool>,
    data_dropped: Arc<AtomicBool>,
}
impl Drop for TrackedBody {
    fn drop(&mut self) {
        self.body_dropped.store(true, Ordering::SeqCst);
    }
}
impl http_body::Body for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        let flag = self.data_dropped.clone();
        std::pin::Pin::new(&mut self.inner)
            .poll_frame(cx)
            .map(|frame| {
                frame.map(|frame| {
                    frame.map(|frame| {
                        frame.map_data(|data| {
                            Bytes::from_owner(PayloadOwner {
                                bytes: data,
                                dropped: flag,
                            })
                        })
                    })
                })
            })
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}
struct BodyFixture {
    _directory: tempfile::TempDir,
    state: AppState,
    secret: plurx_core::secrets::Secret,
    grant: uuid::Uuid,
    library: i64,
    private: i64,
    item: i64,
    path: std::path::PathBuf,
}
async fn body_fixture() -> BodyFixture {
    use plurx_core::{
        domain::{ItemKind, MetadataPatch, NewItem},
        store::SqliteStore,
    };
    let directory = tempfile::tempdir().expect("source fixture directory");
    let path = directory.path().join("source.sqlite");
    let store = SqliteStore::open(&path).expect("source fixture store");
    let (_, mut state) = super::super::tests::test_app_with_state();
    state.store = Arc::new(store);
    state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("enable source fixture");
    state
        .store
        .sharing_identity(1000)
        .await
        .expect("source identity");
    let mut libraries = Vec::new();
    for name in ["Shared", "Private"] {
        libraries.push(
            state
                .store
                .create_library(&NewLibrary {
                    name: name.into(),
                    kind: LibraryKind::Movies,
                    paths: vec![directory.path().join(name)],
                    anime: false,
                })
                .await
                .expect("source library")
                .id,
        );
    }
    let connection = rusqlite::Connection::open(&path).expect("candidate fixture writer");
    connection
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_ITEM_IDENTITY_SCHEMA)
        .expect("candidate item identity");
    connection
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_SCHEMA)
        .expect("candidate catalogue");
    drop(connection);
    let mut first = 0;
    for index in 0..200 {
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: libraries[0],
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Fixture {index:03}"),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("source item");
        state
            .store
            .apply_metadata(
                item,
                &MetadataPatch {
                    overview: Some("x".repeat(8000)),
                    ..Default::default()
                },
            )
            .await
            .expect("bounded large metadata");
        if index == 0 {
            first = item;
        }
    }
    let invitation = uuid::Uuid::new_v4();
    let grant = uuid::Uuid::new_v4();
    let secret = new_secret().expect("synthetic grant secret");
    state
        .store
        .create_share_invitation(InvitationRecord {
            id: invitation,
            token_hash: "a".repeat(64),
            library_ids: vec![libraries[0]],
            created_at_ms: 1000,
            expires_at_ms: 2000,
        })
        .await
        .expect("invitation");
    state
        .store
        .claim_share(ShareClaim {
            invitation_id: invitation,
            invitation_hash: "a".repeat(64),
            claim_id: uuid::Uuid::new_v4(),
            grant_id: grant,
            recipient_server_id: uuid::Uuid::new_v4(),
            recipient_name: "Synthetic recipient".into(),
            credential_hash: secret_hash(SecretDomain::Grant, &secret),
            now_ms: 1001,
        })
        .await
        .expect("grant");
    state
        .store
        .approve_share(grant, 1, 1002)
        .await
        .expect("approval");
    BodyFixture {
        _directory: directory,
        state,
        secret,
        grant,
        library: libraries[0],
        private: libraries[1],
        item: first,
        path,
    }
}
async fn body_server(
    fixture: &BodyFixture,
    body_dropped: Arc<AtomicBool>,
    data_dropped: Arc<AtomicBool>,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Receiver<crate::SharingConnectionCancellation>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>,
) {
    let app = sharing::peer_router(fixture.state.clone()).route(
        "/ordinary/pending",
        get(|| async {
            Response::new(Body::from_stream(futures_util::stream::pending::<
                Result<Bytes, std::convert::Infallible>,
            >()))
        }),
    );
    body_server_app(app, body_dropped, data_dropped).await
}
fn fixture_tracks_shared_body(path: &str) -> bool {
    if path.starts_with("/sharing/v1/art/")
        || (path.contains("/shared/imports/") && path.contains("/art/"))
    {
        return true;
    }
    path.ends_with("/items")
        || path.starts_with("/sharing/v1/items/")
        || (path.contains("/shared/imports/")
            && (path.contains("/items/") || path.ends_with("/continue-watching")))
        || (path.contains("/sharing/imports/") && path.ends_with("/libraries"))
}

#[test]
fn sharing_body_fixture_tracks_continue_watching_and_item_responses() {
    for path in [
        "/api/v1/shared/imports/fixture/continue-watching",
        "/api/v1/sharing/imports/fixture/libraries",
        "/api/v1/shared/imports/fixture/items/7",
        "/api/v1/shared/imports/fixture/libraries/7/items",
        "/sharing/v1/items/7",
    ] {
        assert!(fixture_tracks_shared_body(path), "{path}");
    }
    for path in ["/ordinary/pending", "/api/v1/shared/continue-watching"] {
        assert!(!fixture_tracks_shared_body(path), "{path}");
    }
}

async fn body_server_app(
    app: Router,
    body_dropped: Arc<AtomicBool>,
    data_dropped: Arc<AtomicBool>,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Receiver<crate::SharingConnectionCancellation>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>,
) {
    let socket = tokio::net::TcpSocket::new_v4().expect("fixture socket");
    socket
        .set_send_buffer_size(4096)
        .expect("bounded send buffer");
    socket
        .bind("127.0.0.1:0".parse().expect("loopback address"))
        .expect("bind");
    let listener = socket.listen(8).expect("listen");
    let address = listener.local_addr().expect("address");
    let (accepted, captured) = tokio::sync::oneshot::channel();
    let accepted = Arc::new(Mutex::new(Some(accepted)));
    let app = app.layer(middleware::from_fn(
        move |request: Request<Body>, next: Next| {
            let accepted = accepted.clone();
            let body_dropped = body_dropped.clone();
            let data_dropped = data_dropped.clone();
            async move {
                if let Some(sender) = accepted.lock().expect("capture owner").take() {
                    sender
                        .send(
                            request
                                .extensions()
                                .get::<crate::SharingConnectionCancellation>()
                                .expect("accepted connection seam")
                                .clone(),
                        )
                        .ok();
                }
                let tracked = fixture_tracks_shared_body(request.uri().path());
                let response = next.run(request).await;
                if tracked {
                    let (parts, body) = response.into_parts();
                    Response::from_parts(
                        parts,
                        Body::new(TrackedBody {
                            inner: body,
                            body_dropped,
                            data_dropped,
                        }),
                    )
                } else {
                    response
                }
            }
        },
    ));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let served = tokio::spawn(crate::serve_http(
        listener,
        app,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    (address, captured, stop, served)
}
async fn await_flag(flag: &AtomicBool, expected: bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while flag.load(Ordering::SeqCst) != expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bounded fixture observation");
}

struct ActiveMonitor(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ActiveMonitor {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[test]
fn sharing_receiver_file_alias_binds_current_lifecycle_and_complete_lossless_reference() {
    use plurx_core::{
        secrets::CredentialKey,
        sharing::{ImportSummary, SharingIdentity},
        sharing_file_locators::FileLocatorKey,
    };
    let summary = ImportSummary {
        id: uuid::Uuid::new_v4(),
        source_server_id: uuid::Uuid::new_v4(),
        catalogue_epoch: uuid::Uuid::new_v4(),
        source_name: "Source".into(),
        claim_id: uuid::Uuid::new_v4(),
        remote_grant_id: Some(uuid::Uuid::new_v4()),
        state: "active".into(),
        assignment_generation: 1,
        lifecycle_generation: i64::MAX,
        endpoint_generation: 1,
        observed_endpoint_revision: None,
        endpoints: vec![],
    };
    let reference = SharedReference {
        import_id: summary.id,
        server_id: summary.source_server_id,
        catalogue_epoch: summary.catalogue_epoch,
        library_id: source_id("0").expect("zero library"),
        item_id: source_id("9223372036854775807").expect("lossless item"),
    };
    // A closed metadata DTO fixture; this test allocates no media/producer.
    let file: plurx_core::sharing_catalogue_details::SourcePlayableFile = serde_json::from_value(json!({"file_id":"0","revision":"a".repeat(64),"size":"23","dolby_vision":{},"audio_offset_ms":0,"probed":true,"audio_streams":[],"subtitle_streams":[],"chapters":[],"skip_regions":[]})).expect("closed Source metadata");
    let master = CredentialKey::from_bytes([59; 32]);
    let receiver = SharingIdentity {
        server_id: uuid::Uuid::new_v4(),
        catalogue_epoch: uuid::Uuid::new_v4(),
        created_at_ms: 1000,
    };
    let envelope =
        FileLocatorKey::generate_sealed(&master, &receiver).expect("sealed B purpose key");
    let key = FileLocatorKey::open(&master, &receiver, &envelope).expect("B key");
    let payload = receiver_file_metadata(&summary, reference.clone(), file.clone(), Some(&key))
        .expect("B alias");
    assert_eq!(payload["file_id"], "0");
    assert_eq!(
        payload["reference"]["item"]["item_id"],
        "9223372036854775807"
    );
    assert_eq!(
        payload["reference"]["lifecycle_generation"].as_i64(),
        Some(i64::MAX)
    );
    let base = payload["file_base"].as_str().expect("advertised alias");
    let locator = base
        .strip_prefix(&format!("/api/v1/shared/imports/{}/files/", summary.id))
        .expect("B-only file namespace");
    assert_eq!(locator.len(), 236);
    let recovered = key
        .verify(locator, summary.id, summary.lifecycle_generation)
        .expect("full signed identity");
    assert_eq!(recovered.item, reference);
    assert_eq!(recovered.file_id.as_str(), "0");
    assert_eq!(recovered.revision.as_str(), "a".repeat(64));
    assert!(key
        .verify(locator, summary.id, summary.lifecycle_generation - 1)
        .is_err());
    let browse = receiver_file_metadata(&summary, reference.clone(), file.clone(), None)
        .expect("browse without purpose readiness");
    assert!(browse.get("file_base").is_none());
    let mut foreign = reference;
    foreign.server_id = uuid::Uuid::new_v4();
    assert!(receiver_file_metadata(&summary, foreign, file, Some(&key)).is_err());
}

#[tokio::test]
async fn sharing_catalogue_connection_monitor_registry_is_bounded_and_owned() {
    let connection = crate::SharingConnectionCancellation::new();
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for _ in 0..32 {
        let active = active.clone();
        connection
            .monitor(async move {
                active.fetch_add(1, Ordering::SeqCst);
                let _owner = ActiveMonitor(active);
                std::future::pending::<()>().await;
            })
            .expect("bounded registry slot");
    }
    assert!(connection.monitor(std::future::pending::<()>()).is_err());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while active.load(Ordering::SeqCst) != 32 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all monitors started");
    drop(connection);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("connection owner aborts and releases every monitor");
}
#[tokio::test]
async fn sharing_catalogue_completed_responses_release_authority_on_keep_alive_connection() {
    let _serial = BODY_FIXTURES.lock().await;
    let fixture = body_fixture().await;
    let baseline = CONTENT_MONITORS.available_permits();
    let (address, captured, stop, served) = body_server(
        &fixture,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let client = tokio::net::TcpStream::connect(address)
        .await
        .expect("client");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, Body>(hyper_util::rt::TokioIo::new(client))
            .await
            .expect("HTTP2 handshake");
    let driver = tokio::spawn(driver);
    let request = || {
        Request::builder()
            .uri("http://fixture/sharing/v1/libraries")
            .header(
                "authorization",
                format!("CinemaShare {}", fixture.secret.expose()),
            )
            .body(Body::empty())
            .expect("request")
    };
    // Catalogue JSON is complete when its handler returns, so its
    // pre-return check is the authority point. An exhausted media-body
    // pool cannot refuse it.
    let occupied = CONTENT_MONITORS
        .clone()
        .try_acquire_many_owned(baseline as u32)
        .expect("occupy global media-body pool");
    let response = sender
        .send_request(request())
        .await
        .expect("metadata response");
    assert_eq!(response.status(), StatusCode::OK);
    response
        .into_body()
        .collect()
        .await
        .expect("complete metadata");
    drop(occupied);
    let connection = captured.await.expect("accepted connection");
    // Well past the former bounds (32 per connection, 64 per node): a
    // completed response leaves nothing behind on its keep-alive transport.
    for _ in 0..80 {
        let response = sender
            .send_request(request())
            .await
            .expect("allowed metadata");
        assert_eq!(response.status(), StatusCode::OK);
        response
            .into_body()
            .collect()
            .await
            .expect("fully consumed response");
        assert_eq!(
            CONTENT_MONITORS.available_permits(),
            baseline,
            "a completed response holds no monitor"
        );
    }
    assert!(!connection.0.is_cancelled());
    // Revocation is enforced by the next response's own authority point.
    fixture
        .state
        .store
        .revoke_share(fixture.grant, 2000)
        .await
        .expect("grant revocation");
    let refused = sender
        .send_request(request())
        .await
        .expect("revoked response");
    assert!(!refused.status().is_success());
    refused
        .into_body()
        .collect()
        .await
        .expect("closed refusal body");
    assert!(
        !connection.0.is_cancelled(),
        "a refusal does not close the shared transport"
    );
    drop(sender);
    let _ = driver.await;
    stop.send(()).expect("fixture stop");
    assert_eq!(
        served.await.expect("server task").expect("server result"),
        crate::HttpDrain::Complete
    );
}
#[tokio::test]
async fn sharing_monitored_body_drop_ends_its_monitor_and_releases_its_permit() {
    let pool = Arc::new(tokio::sync::Semaphore::new(1));
    let connection = tokio_util::sync::CancellationToken::new();
    let live = connection.child_token();
    let mut body = MonitoredBody {
        inner: Body::from("complete media"),
        _permit: pool.clone().try_acquire_owned().expect("one body permit"),
        _live: live.clone().drop_guard(),
    };
    assert_eq!(pool.available_permits(), 0);
    let data = body
        .frame()
        .await
        .expect("frame")
        .expect("data frame")
        .into_data()
        .expect("data");
    assert_eq!(&data[..], b"complete media");
    assert!(http_body::Body::is_end_stream(&body));
    // Hyper drops a finished body; EOF alone is not the release.
    assert!(!live.is_cancelled());
    assert_eq!(pool.available_permits(), 0);
    drop(body);
    assert!(live.is_cancelled(), "body drop ends its monitor");
    assert_eq!(pool.available_permits(), 1, "body drop returns its permit");
    assert!(
        !connection.is_cancelled(),
        "a finished response never closes its connection"
    );
}
#[tokio::test]
async fn sharing_catalogue_blocked_http1_body_holds_no_monitor_after_authorization() {
    let _serial = BODY_FIXTURES.lock().await;
    let fixture = body_fixture().await;
    let body_dropped = Arc::new(AtomicBool::new(false));
    let data_dropped = Arc::new(AtomicBool::new(false));
    let baseline = CONTENT_MONITORS.available_permits();
    let (address, captured, stop, served) =
        body_server(&fixture, body_dropped.clone(), data_dropped.clone()).await;
    let socket = tokio::net::TcpSocket::new_v4().expect("client socket");
    socket
        .set_recv_buffer_size(4096)
        .expect("small receive buffer");
    let mut client = socket.connect(address).await.expect("client connection");
    let path = format!("/sharing/v1/libraries/{}/items?limit=200", fixture.library);
    client
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: fixture\r\nAuthorization: CinemaShare {}\r\n\r\n",
                fixture.secret.expose()
            )
            .as_bytes(),
        )
        .await
        .expect("catalogue request");
    let mut head = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !head.ends_with(b"\r\n\r\n") {
            head.push(client.read_u8().await.expect("response head"));
        }
    })
    .await
    .expect("response head deadline");
    assert!(
        head.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    let connection = captured.await.expect("captured connection");
    await_flag(&body_dropped, true).await;
    assert!(
        !data_dropped.load(Ordering::SeqCst),
        "writer retains data behind blocked socket"
    );
    assert_eq!(
        CONTENT_MONITORS.available_permits(),
        baseline,
        "an authorized in-memory body holds no monitor"
    );
    fixture
        .state
        .store
        .revoke_share(fixture.grant, 2000)
        .await
        .expect("grant revocation");
    // Bytes complete before revocation are not re-authorized; the next
    // response is refused at its own authority point.
    let refused = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("fresh client")
        .get(format!("http://{address}{path}"))
        .header(
            "authorization",
            format!("CinemaShare {}", fixture.secret.expose()),
        )
        .send()
        .await
        .expect("fresh request");
    assert!(!refused.status().is_success());
    assert!(!connection.0.is_cancelled());
    drop(client);
    await_flag(&data_dropped, true).await;
    stop.send(()).expect("fixture stop");
    assert_eq!(
        served.await.expect("server task").expect("server result"),
        crate::HttpDrain::Complete
    );
}
/// A grant whose first item has an 8 MiB original poster, with the opaque
/// resource that names it.
async fn art_fixture() -> (
    BodyFixture,
    plurx_core::sharing_catalogue_details::CatalogueRevisionKey,
    plurx_core::sharing_artwork::SourceArtResource,
) {
    use plurx_core::{
        sharing_artwork::{artwork_expiry, ArtKind, ArtVariant, SourceArtReference},
        sharing_catalogue_details::CatalogueRevisionKey,
    };
    let mut fixture = body_fixture().await;
    fixture.state.artwork_dir = fixture
        ._directory
        .path()
        .canonicalize()
        .expect("canonical owned path")
        .join("artwork");
    std::fs::create_dir(&fixture.state.artwork_dir).expect("owned artwork fixture");
    let mut bytes = vec![23u8; 8 * 1024 * 1024];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    std::fs::write(fixture.state.artwork_dir.join("fixture.png"), bytes).expect("bounded original");
    let identity = fixture
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("identity");
    let envelope =
        CatalogueRevisionKey::generate_sealed(&fixture.state.sharing.key, identity.clone())
            .expect("fixture key");
    let key = CatalogueRevisionKey::open(&fixture.state.sharing.key, identity.clone(), &envelope)
        .expect("fixture key open");
    let writer = rusqlite::Connection::open(&fixture.path).expect("fixture writer");
    writer
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA)
        .expect("candidate key only");
    writer
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                identity.server_id.to_string(),
                identity.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("key selection");
    writer
        .execute(
            "UPDATE items SET poster_path='fixture.png' WHERE id=?1",
            [fixture.item],
        )
        .expect("poster");
    drop(writer);
    let now = clock_ms();
    let resource = key
        .issue_art(
            &SourceArtReference {
                server_id: identity.server_id,
                catalogue_epoch: identity.catalogue_epoch,
                grant_id: fixture.grant,
                library_id: SourceId::parse(&fixture.library.to_string()).expect("library"),
                item_id: SourceId::parse(&fixture.item.to_string()).expect("item"),
                kind: ArtKind::Poster,
                variant: ArtVariant::Original,
                expires_at_ms: artwork_expiry(now).expect("expiry"),
            },
            now,
        )
        .expect("opaque resource");
    (fixture, key, resource)
}

/// The peer guard gave this route its 3 s default while the handler budgeted
/// 5 s, so a slow but healthy poster was refused as
/// `sharing_authority_unavailable`. The guard is the outer bound: work inside
/// the handler's budget is answered, and work past it is refused by the
/// handler. Tokio time is held, so only the test moves these deadlines.
#[tokio::test]
async fn sharing_source_artwork_outlasts_the_short_peer_deadline() {
    use std::time::Duration;
    let _serial = BODY_FIXTURES.lock().await;
    let _art_serial = super::super::shared_artwork::ART_FIXTURES.lock().await;
    let (fixture, _key, resource) = art_fixture().await;
    let app = sharing::peer_router(fixture.state.clone());
    crate::ffmpeg::fragment_index_engine_digest().await;
    tokio::time::pause();
    for (held_for, expected, code) in [
        (Duration::from_millis(3_500), StatusCode::OK, None),
        (
            Duration::from_millis(4_500),
            StatusCode::SERVICE_UNAVAILABLE,
            Some("sharing_art_unavailable"),
        ),
    ] {
        let pause = super::super::shared_artwork::SOURCE_PAUSE.arm("source_artwork");
        let request = Request::builder()
            .uri(format!("/sharing/v1/art/{}", resource.as_str()))
            .header(
                "authorization",
                format!("CinemaShare {}", fixture.secret.expose()),
            )
            .body(Body::empty())
            .expect("art request");
        let answer = async {
            let response = app.clone().oneshot(request).await.expect("art answer");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
                .await
                .expect("bounded answer");
            (status, bytes)
        };
        let slow = async {
            let held = pause.reached().await;
            tokio::time::advance(held_for).await;
            held.release();
        };
        let ((status, bytes), ()) = tokio::join!(answer, slow);
        let shown = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
        assert_eq!(status, expected, "held {held_for:?}: {shown}");
        match code {
            None => assert_eq!(bytes.len(), 8 * 1024 * 1024),
            Some(code) => {
                let refusal: Value = serde_json::from_slice(&bytes).expect("typed refusal");
                assert_eq!(refusal["code"], code, "held {held_for:?}");
            }
        }
    }
}

#[tokio::test]
async fn sharing_artwork_blocked_http1_http2_bytes_own_their_lease_without_a_monitor() {
    use plurx_core::sharing_artwork::ArtVariant;
    let _serial = BODY_FIXTURES.lock().await;
    let _art_serial = super::super::shared_artwork::ART_FIXTURES.lock().await;
    for h2 in [false, true] {
        let (fixture, key, resource) = art_fixture().await;
        let reference = resource.reference_unverified().expect("closed reference");
        assert!(key.verify_art(&resource, fixture.grant, clock_ms()).is_ok());
        let snapshot = fixture
            .state
            .store
            .source_art_snapshot(
                &secret_hash(SecretDomain::Grant, &fixture.secret),
                fixture.grant,
                &reference,
            )
            .await
            .expect("snapshot query");
        let plurx_core::store::sharing_catalogue_artwork::SourceArtRead::Authorized(snapshot) =
            snapshot
        else {
            panic!("current source artwork snapshot absent");
        };
        assert_eq!(snapshot.filename(), "fixture.png");
        let asset = super::super::images::shared_artwork_asset(
            &fixture.state,
            &snapshot,
            &secret_hash(SecretDomain::Grant, &fixture.secret),
            super::super::shared_artwork::ArtBodyLease::source(false).expect("lease"),
        )
        .await
        .expect("opened image")
        .expect("original exists");
        assert!(asset.still_current().await);
        drop(asset);
        assert!(
            source_art_scope_current(&fixture.state, &reference).await,
            "current source scope"
        );
        if !h2 {
            // The handler bounds the whole request at 4 s and its pre-demand
            // authority re-read at 1 s. Both are real request deadlines, but
            // this block proves the variant answer and demand dedup, so the
            // engine attestation the daemon establishes once per process is
            // warmed first and Tokio time is held: blocking store work then
            // cannot advance those deadlines, however loaded the runner is.
            crate::ffmpeg::fragment_index_engine_digest().await;
            tokio::time::pause();
            let variant = plurx_core::sharing_artwork::SourceArtReference {
                variant: ArtVariant::W300,
                ..reference.clone()
            };
            let variant = key
                .issue_art(&variant, clock_ms())
                .expect("exact canonical variant");
            let mut headers = HeaderMap::new();
            headers.insert(
                "authorization",
                axum::http::HeaderValue::from_str(&format!(
                    "CinemaShare {}",
                    fixture.secret.expose()
                ))
                .expect("fixture auth"),
            );
            for _ in 0..2 {
                let response = super::super::shared_artwork::source(
                    State(fixture.state.clone()),
                    headers.clone(),
                    Path(variant.as_str().to_owned()),
                    RawQuery(None),
                )
                .await
                .expect_err("unpublished variant never falls back to original")
                .into_response();
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
                // A not-yet-rendered size is a scheduled wait, not a failure:
                // the Source says when to ask again.
                assert_eq!(
                    response
                        .headers()
                        .get(axum::http::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()),
                    Some("2"),
                    "variant-busy carries the render retry bound"
                );
            }
            let jobs = rusqlite::Connection::open(&fixture.path)
                .expect("job census")
                .query_row(
                    "SELECT count(*) FROM background_jobs WHERE kind='artwork_derivative'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("count");
            assert_eq!(jobs, 1, "canonical demand is deduplicated");
            headers.insert(
                "authorization",
                axum::http::HeaderValue::from_str(&format!(
                    "CinemaShare {}",
                    new_secret().expect("wrong credential").expose()
                ))
                .expect("auth"),
            );
            let denied = super::super::shared_artwork::source(
                State(fixture.state.clone()),
                headers,
                Path(variant.as_str().to_owned()),
                RawQuery(None),
            )
            .await
            .expect_err("wrong credential before demand")
            .into_response();
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                rusqlite::Connection::open(&fixture.path)
                    .expect("job census")
                    .query_row(
                        "SELECT count(*) FROM background_jobs WHERE kind='artwork_derivative'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .expect("count"),
                jobs,
                "refused authority cannot add render work"
            );
            tokio::time::resume();
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let data = Arc::new(AtomicBool::new(false));
        let before = super::super::shared_artwork::source_capacity();
        let monitors = CONTENT_MONITORS.available_permits();
        let (address, captured, stop, served) =
            body_server(&fixture, dropped.clone(), data.clone()).await;
        let socket = tokio::net::TcpSocket::new_v4().expect("socket");
        socket.set_recv_buffer_size(4096).expect("bounded window");
        let client = socket.connect(address).await.expect("connect");
        let mut raw = None;
        let mut h2_sender = None;
        let mut h2_driver = None;
        let mut h2_body = None;
        if h2 {
            let (mut sender, driver) =
                hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .initial_stream_window_size(1024)
                    .initial_connection_window_size(1024)
                    .handshake::<_, Body>(hyper_util::rt::TokioIo::new(client))
                    .await
                    .expect("H2");
            h2_driver = Some(tokio::spawn(driver));
            let response = sender
                .send_request(
                    Request::builder()
                        .uri(format!(
                            "http://fixture/sharing/v1/art/{}",
                            resource.as_str()
                        ))
                        .header(
                            "authorization",
                            format!("CinemaShare {}", fixture.secret.expose()),
                        )
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("art head");
            assert_eq!(response.status(), StatusCode::OK);
            h2_body = Some(response.into_body());
            h2_sender = Some(sender);
        } else {
            let mut client = client;
            client.write_all(format!("GET /sharing/v1/art/{} HTTP/1.1\r\nHost: fixture\r\nAuthorization: CinemaShare {}\r\n\r\n",resource.as_str(),fixture.secret.expose()).as_bytes()).await.expect("request");
            let mut head = Vec::new();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(client.read_u8().await.expect("head"));
                }
            })
            .await
            .expect("head deadline");
            assert!(
                head.starts_with(b"HTTP/1.1 200"),
                "{}",
                String::from_utf8_lossy(&head)
            );
            raw = Some(client);
        }
        let connection = captured.await.expect("connection");
        await_flag(&dropped, true).await;
        assert!(
            !data.load(Ordering::SeqCst),
            "queued DATA retains actual bytes"
        );
        assert_eq!(
            super::super::shared_artwork::source_capacity(),
            (before.0 - 1, before.1 - 8193),
            "queued bytes own their lease"
        );
        assert_eq!(
            CONTENT_MONITORS.available_permits(),
            monitors,
            "artwork is authorized once and holds no monitor"
        );
        let art_request = || {
            Request::builder()
                .uri(format!(
                    "http://fixture/sharing/v1/art/{}",
                    resource.as_str()
                ))
                .header(
                    "authorization",
                    format!("CinemaShare {}", fixture.secret.expose()),
                )
                .body(Body::empty())
                .expect("art request")
        };
        if h2 {
            h2_body
                .take()
                .expect("first artwork body")
                .collect()
                .await
                .expect("consume artwork");
            // Five completed reads against four operation permits: each
            // returns its lease once its bytes have left the writer.
            for _ in 0..4 {
                tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    while super::super::shared_artwork::source_capacity() != before {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("written bytes return their lease");
                let response = h2_sender
                    .as_mut()
                    .expect("sender")
                    .send_request(art_request())
                    .await
                    .expect("completed art");
                assert_eq!(response.status(), StatusCode::OK);
                response.into_body().collect().await.expect("consume");
            }
            assert!(!connection.0.is_cancelled());
        } else {
            fixture
                .state
                .store
                .revoke_share(fixture.grant, clock_ms())
                .await
                .expect("revoke");
            // Revocation reaches the next fresh read, never bytes that were
            // already authorized and queued.
            let refused = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .expect("fresh client")
                .get(format!(
                    "http://{address}/sharing/v1/art/{}",
                    resource.as_str()
                ))
                .header(
                    "authorization",
                    format!("CinemaShare {}", fixture.secret.expose()),
                )
                .send()
                .await
                .expect("fresh art read");
            assert!(!refused.status().is_success());
            assert!(!connection.0.is_cancelled());
            drop(raw.take());
            await_flag(&data, true).await;
        }
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while super::super::shared_artwork::source_capacity() != before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("bytes return their lease once they leave the writer");
        drop(h2_body);
        drop(h2_sender);
        if let Some(driver) = h2_driver {
            driver.abort();
            let _ = driver.await;
        }
        stop.send(()).expect("stop");
        assert_eq!(
            served.await.expect("server task").expect("server"),
            crate::HttpDrain::Complete
        );
    }
}
#[tokio::test]
async fn sharing_catalogue_viewer_routes_require_login_and_fail_closed_without_import() {
    let (app, state) = super::super::tests::test_app_with_state();
    let import = uuid::Uuid::new_v4();
    let path = format!("/api/v1/shared/imports/{import}/libraries/12/items");
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri(&path)
                .body(Body::empty())
                .expect("synthetic catalogue fixture"),
        )
        .await
        .expect("synthetic catalogue fixture");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/setup")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"username":"catalogue-viewer","password":"synthetic-password"})
                        .to_string(),
                ))
                .expect("synthetic catalogue fixture"),
        )
        .await
        .expect("synthetic catalogue fixture");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("synthetic catalogue fixture")
        .to_bytes();
    let setup: Value = serde_json::from_slice(&bytes).expect("synthetic catalogue fixture");
    let token = setup["token"]
        .as_str()
        .expect("synthetic catalogue fixture");
    for (path, status) in [
        (path, StatusCode::SERVICE_UNAVAILABLE),
        (
            format!("/api/v1/shared/imports/{import}/libraries/01/items"),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/api/v1/shared/imports/{import}/libraries/12/items?q=%FF"),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(path)
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .expect("synthetic catalogue fixture"),
            )
            .await
            .expect("synthetic catalogue fixture");
        assert_eq!(response.status(), status);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("synthetic catalogue fixture")
            .to_bytes();
        let body = String::from_utf8(bytes.to_vec()).expect("synthetic catalogue fixture");
        assert!(!body.contains("synthetic-password"));
    }
    // Manual watched state needs a login, canonical identities and a fresh
    // Source read under a current import; none of these fall back.
    let watched = format!("/api/v1/shared/imports/{import}/items/9007199254740993/watched");
    for (path, login, body, status) in [
        (
            watched.clone(),
            false,
            r#"{"watched":false}"#,
            StatusCode::UNAUTHORIZED,
        ),
        (
            watched.clone(),
            true,
            r#"{"watched":false}"#,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            watched.clone(),
            true,
            r#"{"watched":true}"#,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (watched.clone(), true, "", StatusCode::BAD_REQUEST),
        (
            watched.clone(),
            true,
            r#"{"watched":"no"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            watched.clone(),
            true,
            r#"{"watched":false,"position_ms":0}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            watched.replace("9007199254740993", "01"),
            true,
            r#"{"watched":false}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            watched.replace(&import.to_string(), &import.to_string().to_uppercase()),
            true,
            r#"{"watched":false}"#,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut request = axum::http::Request::builder().method("POST").uri(path);
        if login {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(
                request
                    .body(Body::from(body))
                    .expect("synthetic catalogue fixture"),
            )
            .await
            .expect("synthetic catalogue fixture");
        assert_eq!(response.status(), status, "{body}");
    }
    assert!(state
        .store
        .sharing_imports()
        .await
        .expect("synthetic catalogue fixture")
        .is_empty());
}
enum BlockedReceiverClient {
    Http1(tokio::net::TcpStream),
    Http2(
        hyper::client::conn::http2::SendRequest<Body>,
        hyper::body::Incoming,
        tokio::task::JoinHandle<Result<(), hyper::Error>>,
    ),
}
async fn blocked_receiver_client(
    address: std::net::SocketAddr,
    path: &str,
    token: &str,
    h2: bool,
) -> BlockedReceiverClient {
    let socket = tokio::net::TcpSocket::new_v4().expect("receiver client socket");
    socket
        .set_recv_buffer_size(4096)
        .expect("small receiver window");
    let mut client = socket.connect(address).await.expect("receiver client");
    if h2 {
        let (mut sender, driver) =
            hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                .initial_stream_window_size(1024)
                .initial_connection_window_size(2048)
                .handshake::<_, Body>(hyper_util::rt::TokioIo::new(client))
                .await
                .expect("receiver H2 handshake");
        let driver = tokio::spawn(driver);
        let response = sender
            .send_request(
                Request::builder()
                    .uri(format!("http://fixture{path}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("receiver response");
        assert_eq!(response.status(), StatusCode::OK);
        BlockedReceiverClient::Http2(sender, response.into_body(), driver)
    } else {
        client
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: fixture\r\nAuthorization: Bearer {token}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .expect("receiver request");
        let mut head = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !head.ends_with(b"\r\n\r\n") {
                head.push(client.read_u8().await.expect("receiver header"));
            }
        })
        .await
        .expect("receiver headers deadline");
        assert!(
            head.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&head)
        );
        BlockedReceiverClient::Http1(client)
    }
}
async fn release_receiver_client(client: BlockedReceiverClient) {
    match client {
        BlockedReceiverClient::Http1(socket) => drop(socket),
        BlockedReceiverClient::Http2(sender, body, driver) => {
            drop(body);
            drop(sender);
            let _ = driver.await;
        }
    }
}
#[tokio::test]
async fn sharing_receiver_blocked_http1_and_http2_refuse_next_response_on_login_loss() {
    let _serial = BODY_FIXTURES.lock().await;
    for (h2, loss) in [false, true]
        .into_iter()
        .flat_map(|h2| (0..3).map(move |loss| (h2, loss)))
    {
        let fixture = body_fixture().await;
        let user = fixture
            .state
            .store
            .create_user("receiver-login-viewer", "synthetic-hash", false)
            .await
            .expect("viewer");
        let token = "synthetic-receiver-login";
        let hash = plurx_core::auth::hash_token(token);
        fixture
            .state
            .store
            .create_token(&hash, user.id, None)
            .await
            .expect("login");
        let import = uuid::Uuid::new_v4();
        let local = fixture
            .state
            .store
            .sharing_identity(1000)
            .await
            .expect("B identity");
        let seal = |purpose, value: &str| {
            fixture
                .state
                .sharing
                .key
                .seal_sharing(purpose, local.server_id, import, value)
                .expect("sealed fixture")
        };
        fixture
            .state
            .store
            .create_share_import(NewImport {
                id: import,
                source: SharingIdentity {
                    server_id: uuid::Uuid::new_v4(),
                    catalogue_epoch: uuid::Uuid::new_v4(),
                    created_at_ms: 1000,
                },
                source_name: "Configured offline Source".into(),
                claim_id: uuid::Uuid::new_v4(),
                credential: seal(
                    plurx_core::secrets::SharingSecretPurpose::Credential,
                    "synthetic-credential",
                ),
                claim_secret: seal(
                    plurx_core::secrets::SharingSecretPurpose::Claim,
                    "synthetic-claim",
                ),
                endpoints: vec![Endpoint {
                    ipv4: "100.101.102.103".parse().expect("IP"),
                    ipv6: None,
                    ts_fqdn: "offline.fixture.ts.net".into(),
                    port: 1,
                    spki_sha256: "a".repeat(64),
                }],
                now_ms: 1000,
            })
            .await
            .expect("import");
        fixture
            .state
            .store
            .settle_share_claim(import, uuid::Uuid::new_v4(), true, 1001)
            .await
            .expect("claim");
        fixture
            .state
            .store
            .assign_share_viewers(
                import,
                1,
                vec![Assignment {
                    library_id: source_id("12").expect("ID"),
                    user_id: user.id,
                }],
                1002,
            )
            .await
            .expect("assignment");
        let summary = fixture
            .state
            .store
            .sharing_imports()
            .await
            .expect("imports")
            .into_iter()
            .find(|i| i.id == import)
            .expect("current import");
        let scope = receiver_scope(
            &summary,
            vec![source_id("12").expect("ID")],
            Vec::new(),
            Vec::new(),
        )
        .expect("scope")
        .scope;
        let app=Router::new().route("/test/shared/items",get(move |State(state):State<AppState>,super::super::extract::AuthUser(user):super::super::extract::AuthUser,super::super::extract::RawToken(token):super::super::extract::RawToken| { let scope = scope.clone(); async move{receiver_json_scoped(&state,&token,user.id,vec![scope],Vec::new(),json!({"receiver_test_payload":"x".repeat(2*1024*1024)})).await} }))
                .route_layer(middleware::from_fn_with_state(fixture.state.clone(),receiver_content_guard)).with_state(fixture.state.clone());
        let body_dropped = Arc::new(AtomicBool::new(false));
        let data_dropped = Arc::new(AtomicBool::new(false));
        let (address, captured, stop, served) =
            body_server_app(app, body_dropped.clone(), data_dropped.clone()).await;
        let client = blocked_receiver_client(address, "/test/shared/items", token, h2).await;
        let connection = captured.await.expect("accepted receiver connection");
        await_flag(&body_dropped, true).await;
        assert!(
            !data_dropped.load(Ordering::SeqCst),
            "actual receiver DATA remains blocked"
        );
        match loss {
            0 => {
                assert!(fixture
                    .state
                    .store
                    .delete_token(&hash)
                    .await
                    .expect("revoke login"));
            }
            1 => fixture
                .state
                .store
                .disable_share_import(import, 1003)
                .await
                .expect("disable import"),
            2 => {
                fixture
                    .state
                    .store
                    .assign_share_viewers(import, 2, Vec::new(), 1003)
                    .await
                    .expect("remove assignment");
            }
            _ => unreachable!(),
        }
        // The blocked body was complete and authorized before the loss; the
        // next response is refused at its own authority point.
        let refused = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("fresh client")
            .get(format!("http://{address}/test/shared/items"))
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("fresh receiver request");
        assert!(!refused.status().is_success(), "loss {loss}");
        assert!(!connection.0.is_cancelled());
        release_receiver_client(client).await;
        await_flag(&data_dropped, true).await;
        stop.send(()).expect("stop");
        assert_eq!(
            served.await.expect("server task").expect("server result"),
            crate::HttpDrain::Complete
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires disposable CGNAT network and PLURX_SHARING_FIXTURE_IP"]
async fn sharing_receiver_pinned_decision_http1_http2_revalidates_file_assignment_and_login() {
    use http_body_util::BodyExt;
    use plurx_core::{
        config::{SharingEgressConfig, SharingNetworkConfig},
        secrets::SharingSecretPurpose,
        sharing_catalogue_details::CatalogueRevisionKey,
        sharing_file_locators::{FileLocatorKey, FileLocatorReference},
        sharing_tls::{LiveNodeTls, SharingTlsListener},
        store::SqliteStore,
    };
    async fn exchange(
        address: std::net::SocketAddr,
        h2: bool,
        request: Request<Body>,
    ) -> (StatusCode, Bytes) {
        let socket = tokio::net::TcpStream::connect(address)
            .await
            .expect("B socket");
        if h2 {
            let (mut sender, driver) =
                hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .handshake::<_, Body>(hyper_util::rt::TokioIo::new(socket))
                    .await
                    .expect("H2 handshake");
            let driver = tokio::spawn(driver);
            let response = sender.send_request(request).await.expect("B response");
            let status = response.status();
            let payload = response
                .into_body()
                .collect()
                .await
                .expect("B body")
                .to_bytes();
            drop(sender);
            driver.abort();
            let _ = driver.await;
            (status, payload)
        } else {
            let (mut sender, driver) = hyper::client::conn::http1::handshake::<_, Body>(
                hyper_util::rt::TokioIo::new(socket),
            )
            .await
            .expect("H1 handshake");
            let driver = tokio::spawn(driver);
            let response = sender.send_request(request).await.expect("B response");
            let status = response.status();
            let payload = response
                .into_body()
                .collect()
                .await
                .expect("B body")
                .to_bytes();
            drop(sender);
            driver.abort();
            let _ = driver.await;
            (status, payload)
        }
    }
    let _serial = BODY_FIXTURES.lock().await;
    let address: std::net::IpAddr = std::env::var("PLURX_SHARING_FIXTURE_IP")
        .expect("explicit CGNAT fixture")
        .parse()
        .expect("address");
    assert!(is_tailnet_address(address));
    for h2 in [false, true] {
        let source = body_fixture().await;
        let tls_dir = tempfile::tempdir().expect("Source TLS fixture");
        let tls = Arc::new(
            LiveNodeTls::open(&tls_dir.path().join("tls"), clock_ms() / 1000).expect("Source TLS"),
        );
        let (pin, _) = tls.status().expect("Source SPKI");
        let listener = tokio::net::TcpListener::bind((address, 0))
            .await
            .expect("Source CGNAT listener");
        let endpoint = Endpoint {
            ipv4: match address {
                std::net::IpAddr::V4(ip) => ip,
                _ => panic!("IPv4 fixture"),
            },
            ipv6: None,
            ts_fqdn: "source.fixture.ts.net".into(),
            port: listener.local_addr().expect("Source address").port(),
            spki_sha256: pin,
        };
        let (source_stop, source_stopped) = tokio::sync::oneshot::channel();
        let source_task = tokio::spawn(crate::serve_http(
            SharingTlsListener::new(listener, tls),
            sharing::peer_router(source.state.clone()),
            async move {
                let _ = source_stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        let receiver_dir = tempfile::tempdir().expect("B fixture");
        let receiver_path = receiver_dir.path().join("receiver.sqlite");
        let (_, mut receiver) = super::super::tests::test_app_with_state();
        receiver.store = Arc::new(SqliteStore::open(&receiver_path).expect("B Store"));
        receiver.runtime_cache_dir = receiver_dir
            .path()
            .canonicalize()
            .expect("canonical B cache")
            .join("runtime");
        std::fs::create_dir(&receiver.runtime_cache_dir).expect("runtime cache fixture");
        receiver.sharing = Arc::new(crate::sharing::SharingManager::new(
            receiver.sharing.key.clone(),
            receiver_dir.path().join("unused-tls"),
            SharingNetworkConfig {
                bind: "127.0.0.1:32444".parse().expect("unused bind"),
                egress: SharingEgressConfig::LocalAddress { address },
                ..SharingNetworkConfig::default()
            },
        ));
        receiver
            .store
            .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
            .await
            .expect("enable B");
        let user = receiver
            .store
            .create_user("receiver-current-viewer", "synthetic-hash", false)
            .await
            .expect("viewer");
        let token = "synthetic-receiver-current-login";
        let hash = plurx_core::auth::hash_token(token);
        receiver
            .store
            .create_token(&hash, user.id, None)
            .await
            .expect("login");
        let local = receiver
            .store
            .sharing_identity(1000)
            .await
            .expect("B identity");
        let remote = source
            .state
            .store
            .sharing_identity(1000)
            .await
            .expect("Source identity");
        rusqlite::Connection::open(&source.path)
            .expect("Source fixture writer")
            .execute(
                "UPDATE sharing_exports SET recipient_server_id=?1 WHERE id=?2",
                rusqlite::params![local.server_id.to_string(), source.grant.to_string()],
            )
            .expect("bind grant to actual B identity");
        let import = uuid::Uuid::new_v4();
        let credential = crate::sharing::ImportCredential::encode(
            &source.secret,
            uuid::Uuid::new_v4(),
            1000,
            "Fixture B",
            2000,
            None,
        )
        .expect("closed credential");
        assert_eq!(
            receiver
                .store
                .create_share_import(NewImport {
                    id: import,
                    source: remote.clone(),
                    source_name: "Fixture Source".into(),
                    claim_id: uuid::Uuid::new_v4(),
                    credential: receiver
                        .sharing
                        .key
                        .seal_sharing(
                            SharingSecretPurpose::Credential,
                            local.server_id,
                            import,
                            credential.expose()
                        )
                        .expect("seal credential"),
                    claim_secret: receiver
                        .sharing
                        .key
                        .seal_sharing(
                            SharingSecretPurpose::Claim,
                            local.server_id,
                            import,
                            "synthetic-claim"
                        )
                        .expect("seal claim"),
                    endpoints: vec![endpoint.clone()],
                    now_ms: 1000
                })
                .await
                .expect("B import"),
            ImportOutcome::Created
        );
        receiver
            .store
            .settle_share_claim(import, source.grant, true, 1001)
            .await
            .expect("active B import");
        let library = source_id(&source.library.to_string()).expect("ID");
        receiver
            .store
            .assign_share_viewers(
                import,
                1,
                vec![Assignment {
                    library_id: library.clone(),
                    user_id: user.id,
                }],
                1002,
            )
            .await
            .expect("assignment");

        let source_file = source._directory.path().join("decision.mp4");
        std::fs::write(&source_file, b"actual fixture presence").expect("Source file");
        let envelope =
            CatalogueRevisionKey::generate_sealed(&source.state.sharing.key, remote.clone())
                .expect("Source key");
        let source_key =
            CatalogueRevisionKey::open(&source.state.sharing.key, remote.clone(), &envelope)
                .expect("Source signer");
        let writer = rusqlite::Connection::open(&source.path).expect("Source writer");
        writer
            .execute_batch(
                plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA,
            )
            .expect("Source schema");
        writer
            .execute(
                "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
                rusqlite::params![
                    remote.server_id.to_string(),
                    remote.catalogue_epoch.to_string(),
                    envelope.as_stored()
                ],
            )
            .expect("Source key");
        writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate) VALUES(0,?1,?2,23,1000,60000,'mp4','h264',1920,1080,8,1000000)",rusqlite::params![source.item,source_file.to_str().expect("path")]).expect("Source file identity zero");
        drop(writer);
        let hash = secret_hash(SecretDomain::Grant, &source.secret);
        let plurx_core::store::sharing_catalogue_details::SourceDetailsRead::Authorized(witness) =
            source
                .state
                .store
                .source_item_file_witness(
                    &hash,
                    source.grant,
                    source_id(&source.item.to_string()).expect("item"),
                    source_id("0").expect("file"),
                )
                .await
                .expect("witness")
        else {
            panic!("authorized")
        };
        let reference = FileLocatorReference {
            item: SharedReference {
                import_id: import,
                server_id: remote.server_id,
                catalogue_epoch: remote.catalogue_epoch,
                library_id: library.clone(),
                item_id: source_id(&source.item.to_string()).expect("item"),
            },
            file_id: source_id("0").expect("zero"),
            revision: source_key.file_revision(&witness).expect("revision"),
            lifecycle_generation: 1,
        };
        let envelope =
            FileLocatorKey::generate_sealed(&receiver.sharing.key, &local).expect("B key");
        let writer = rusqlite::Connection::open(&receiver_path).expect("B writer");
        writer
            .execute_batch(
                plurx_core::store::sharing_file_locators::CANDIDATE_FILE_LOCATOR_KEY_SCHEMA,
            )
            .expect("B schema");
        writer
            .execute(
                "INSERT INTO sharing_file_locator_keys VALUES(1,?1,?2,?3)",
                rusqlite::params![
                    local.server_id.to_string(),
                    local.catalogue_epoch.to_string(),
                    envelope.as_stored()
                ],
            )
            .expect("B key");
        drop(writer);
        let key = FileLocatorKey::open(&receiver.sharing.key, &local, &envelope).expect("B signer");
        let locator = key.issue(&reference).expect("signed locator");
        let caps:plurx_core::playback::DeviceCaps=serde_json::from_value(json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]})).expect("caps");
        let input = super::super::shared_playback::SourceDecisionRequest {
            reference: super::super::hls::SourcePlaybackTarget {
                server_id: remote.server_id,
                catalogue_epoch: remote.catalogue_epoch,
                library_id: library.clone(),
                item_id: reference.item.item_id.clone(),
                file_id: reference.file_id.clone(),
                revision: reference.revision.clone(),
            },
            caps: caps.clone(),
            audio: None,
            subtitle: None,
            audio_offset_ms: None,
            force: None,
        };
        let (_, expected) = receiver
            .sharing
            .read_file_decision(&receiver, user.id, &reference, &input)
            .await
            .expect("actual pinned Source decision");
        let expected =
            super::super::sharing_decision_decode::DecodedDecision::parse(expected.decision, 0)
                .expect("complete engine");
        let expected = serde_json::to_value(
            super::super::sharing_playback_wire::project_decoded_decision(
                expected, &reference, &key,
            )
            .expect("expected B projection"),
        )
        .expect("JSON");
        let (b_address, _captured, stop, served) = body_server_app(
            super::super::router(receiver.clone()),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        // A real authenticated item read must advertise the same signed
        // tuple used by decision clients; no client invents its lifecycle.
        let request = Request::builder()
            .uri(format!(
                "http://fixture/api/v1/shared/imports/{import}/items/{}",
                source.item
            ))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .expect("B item request");
        let (status, payload) = exchange(b_address, h2, request).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&payload)
        );
        let details: Value = serde_json::from_slice(&payload).expect("actual B item details");
        assert_eq!(details["lifecycle_generation"].as_i64(), Some(1));
        let advertised = details["files"]
            .as_array()
            .expect("files")
            .iter()
            .find(|file| file["file_id"] == "0")
            .expect("Source file zero");
        assert_eq!(advertised["file_base"], locator.file_base());
        assert_eq!(
            advertised["reference"]["lifecycle_generation"].as_i64(),
            Some(1)
        );
        assert_eq!(
            advertised["reference"]["item"],
            serde_json::to_value(&reference.item).expect("full reference")
        );
        let path = format!(
            "{}/decision",
            advertised["file_base"].as_str().expect("B alias")
        );
        for case in 0..5 {
            if case == 2 {
                rusqlite::Connection::open(&source.path)
                    .expect("Source writer")
                    .execute("UPDATE files SET mtime=mtime+1 WHERE id=0", [])
                    .expect("change actual revision");
            }
            if case == 3 {
                rusqlite::Connection::open(&source.path)
                    .expect("Source writer")
                    .execute("UPDATE files SET mtime=1000 WHERE id=0", [])
                    .expect("restore revision");
                receiver
                    .store
                    .assign_share_viewers(import, 2, vec![], 1003)
                    .await
                    .expect("remove current viewer assignment");
            }
            if case == 4 {
                receiver
                    .store
                    .assign_share_viewers(
                        import,
                        3,
                        vec![Assignment {
                            library_id: library.clone(),
                            user_id: user.id,
                        }],
                        1004,
                    )
                    .await
                    .expect("restore current assignment");
                receiver
                    .store
                    .delete_token(&plurx_core::auth::hash_token(token))
                    .await
                    .expect("revoke actual B login");
            }
            let request_path = if case == 1 {
                let mut forged = locator.file_base();
                let last = forged.pop().expect("nonempty signed locator");
                forged.push(if last == 'a' { 'b' } else { 'a' });
                format!("{forged}/decision")
            } else {
                path.clone()
            };
            let request = Request::builder()
                .method("POST")
                .uri(format!("http://fixture{request_path}"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({"caps":caps})).expect("body"),
                ))
                .expect("request");
            let (status, payload) = exchange(b_address, h2, request).await;
            if case == 0 {
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{}",
                    String::from_utf8_lossy(&payload)
                );
                assert_eq!(
                    serde_json::from_slice::<Value>(&payload).expect("complete B engine"),
                    expected
                );
            } else {
                assert!(
                    !status.is_success(),
                    "must refuse changed authority H2={h2} case={case}"
                );
            }
            for database in [&source.path, &receiver_path] {
                let sessions: i64 = rusqlite::Connection::open(database)
                    .expect("session census")
                    .query_row("SELECT count(*) FROM media_sessions", [], |r| r.get(0))
                    .expect("census");
                assert_eq!(sessions, 0, "decisions never allocate Source/B sessions");
            }
        }
        let _ = stop.send(());
        served.await.expect("B server").expect("B shutdown");
        let _ = source_stop.send(());
        source_task
            .await
            .expect("Source server")
            .expect("Source shutdown");
    }
}
/// Runs only inside the explicitly assigned disposable CGNAT container.
/// The real Source router, SPKI dialer, identity check, receiver router and
/// Store authorities remain in the path.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires disposable CGNAT network and PLURX_SHARING_FIXTURE_IP"]
async fn sharing_receiver_pinned_source_blocked_http1_http2_revalidate_current_scope() {
    use plurx_core::{
        config::{SharingEgressConfig, SharingNetworkConfig},
        secrets::SharingSecretPurpose,
        sharing_tls::{LiveNodeTls, SharingTlsListener},
        store::SqliteStore,
    };
    let _serial = BODY_FIXTURES.lock().await;
    let address: std::net::IpAddr = std::env::var("PLURX_SHARING_FIXTURE_IP")
        .expect("explicit disposable CGNAT address")
        .parse()
        .expect("numeric address");
    assert!(is_tailnet_address(address));
    for h2 in [false, true] {
        for change in 0..16 {
            let mut source = body_fixture().await;
            let artwork = change >= 9;
            if artwork {
                source.state.artwork_dir = source
                    ._directory
                    .path()
                    .canonicalize()
                    .expect("canonical Source art")
                    .join("artwork");
                std::fs::create_dir(&source.state.artwork_dir).expect("art namespace");
                let mut bytes = vec![23u8; 8 * 1024 * 1024];
                bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
                std::fs::write(source.state.artwork_dir.join("fixture.png"), bytes)
                    .expect("bounded asset");
                rusqlite::Connection::open(&source.path)
                    .expect("poster writer")
                    .execute(
                        "UPDATE items SET poster_path='fixture.png' WHERE id=?1",
                        [source.item],
                    )
                    .expect("poster");
            }
            let tls_dir = tempfile::tempdir().expect("Source TLS fixture");
            let tls = Arc::new(
                LiveNodeTls::open(&tls_dir.path().join("tls"), clock_ms() / 1000)
                    .expect("Source TLS"),
            );
            let (pin, _) = tls.status().expect("Source SPKI");
            let listener = tokio::net::TcpListener::bind((address, 0))
                .await
                .expect("Source CGNAT listener");
            let endpoint = Endpoint {
                ipv4: match address {
                    std::net::IpAddr::V4(ip) => ip,
                    _ => panic!("IPv4 fixture"),
                },
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: listener.local_addr().expect("Source address").port(),
                spki_sha256: pin,
            };
            let (source_stop, source_stopped) = tokio::sync::oneshot::channel();
            let source_task = tokio::spawn(crate::serve_http(
                SharingTlsListener::new(listener, tls),
                sharing::peer_router(source.state.clone()),
                async move {
                    let _ = source_stopped.await;
                },
                crate::HTTP_TIMEOUTS,
            ));
            let receiver_dir = tempfile::tempdir().expect("B fixture");
            let receiver_path = receiver_dir.path().join("receiver.sqlite");
            let (_, mut receiver) = super::super::tests::test_app_with_state();
            receiver.store = Arc::new(SqliteStore::open(&receiver_path).expect("B Store"));
            receiver.runtime_cache_dir = receiver_dir
                .path()
                .canonicalize()
                .expect("canonical B cache")
                .join("runtime");
            std::fs::create_dir(&receiver.runtime_cache_dir).expect("runtime cache fixture");
            receiver.sharing = Arc::new(crate::sharing::SharingManager::new(
                receiver.sharing.key.clone(),
                receiver_dir.path().join("unused-tls"),
                SharingNetworkConfig {
                    bind: "127.0.0.1:32444".parse().expect("unused bind"),
                    egress: SharingEgressConfig::LocalAddress { address },
                    ..SharingNetworkConfig::default()
                },
            ));
            receiver
                .store
                .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
                .await
                .expect("enable B");
            let user = receiver
                .store
                .create_user("receiver-current-viewer", "synthetic-hash", false)
                .await
                .expect("viewer");
            let token = "synthetic-receiver-current-login";
            let hash = plurx_core::auth::hash_token(token);
            receiver
                .store
                .create_token(&hash, user.id, None)
                .await
                .expect("login");
            let local = receiver
                .store
                .sharing_identity(1000)
                .await
                .expect("B identity");
            let remote = source
                .state
                .store
                .sharing_identity(1000)
                .await
                .expect("Source identity");
            rusqlite::Connection::open(&source.path)
                .expect("Source fixture writer")
                .execute(
                    "UPDATE sharing_exports SET recipient_server_id=?1 WHERE id=?2",
                    rusqlite::params![local.server_id.to_string(), source.grant.to_string()],
                )
                .expect("bind grant to actual B identity");
            let import = uuid::Uuid::new_v4();
            let credential = crate::sharing::ImportCredential::encode(
                &source.secret,
                uuid::Uuid::new_v4(),
                1000,
                "Fixture B",
                2000,
                None,
            )
            .expect("closed credential");
            assert_eq!(
                receiver
                    .store
                    .create_share_import(NewImport {
                        id: import,
                        source: remote.clone(),
                        source_name: "Fixture Source".into(),
                        claim_id: uuid::Uuid::new_v4(),
                        credential: receiver
                            .sharing
                            .key
                            .seal_sharing(
                                SharingSecretPurpose::Credential,
                                local.server_id,
                                import,
                                credential.expose()
                            )
                            .expect("seal credential"),
                        claim_secret: receiver
                            .sharing
                            .key
                            .seal_sharing(
                                SharingSecretPurpose::Claim,
                                local.server_id,
                                import,
                                "synthetic-claim"
                            )
                            .expect("seal claim"),
                        endpoints: vec![endpoint.clone()],
                        now_ms: 1000
                    })
                    .await
                    .expect("B import"),
                ImportOutcome::Created
            );
            receiver
                .store
                .settle_share_claim(import, source.grant, true, 1001)
                .await
                .expect("active B import");
            let library = source_id(&source.library.to_string()).expect("ID");
            receiver
                .store
                .assign_share_viewers(
                    import,
                    1,
                    vec![Assignment {
                        library_id: library.clone(),
                        user_id: user.id,
                    }],
                    1002,
                )
                .await
                .expect("assignment");
            if change == 0 {
                let mut refused = endpoint.clone();
                refused.port = 1;
                let started = std::time::Instant::now();
                let (peer, identity) = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    crate::sharing_client::PeerConnection::verified(
                        &receiver.sharing,
                        &[refused, endpoint.clone()],
                        &remote,
                    ),
                )
                .await
                .expect("dead DNS/refused hint cannot delay reachable approved hint")
                .expect("pinned reachable hint");
                assert_eq!(identity.server_id, remote.server_id);
                assert!(started.elapsed() < std::time::Duration::from_secs(1));
                drop(peer);
            }
            if change == 1 {
                use plurx_core::store::sharing_catalogue::{RemoteWatch, RemoteWatchUpdate};
                let item_ids: Vec<i64> = {
                    let writer =
                        rusqlite::Connection::open(&source.path).expect("Source identity reader");
                    let mut statement = writer
                        .prepare("SELECT id FROM items WHERE library_id=?1 ORDER BY id")
                        .expect("IDs");
                    let rows = statement
                        .query_map([source.library], |row| row.get(0))
                        .expect("current IDs")
                        .collect::<Result<Vec<_>, _>>()
                        .expect("closed IDs");
                    rows
                };
                assert_eq!(item_ids.len(), 200);
                for item in item_ids {
                    receiver
                        .store
                        .save_remote_watch(RemoteWatchUpdate {
                            import_id: import,
                            library_id: library.clone(),
                            item_id: source_id(&item.to_string()).expect("ID"),
                            user_id: user.id,
                            lifecycle_generation: 1,
                            assignment_generation: 2,
                            progress: RemoteWatch {
                                position_ms: 1000,
                                duration_ms: Some(60000),
                                watched: false,
                                sequence: 1,
                                updated_at_ms: 1001,
                            },
                        })
                        .await
                        .expect("B-owned Continue Watching history");
                }
            }
            let details = matches!(change, 3 | 4);
            if details || artwork {
                use plurx_core::sharing_catalogue_details::CatalogueRevisionKey;
                let envelope = CatalogueRevisionKey::generate_sealed(
                    &source.state.sharing.key,
                    remote.clone(),
                )
                .expect("revision fixture key");
                let writer =
                    rusqlite::Connection::open(&source.path).expect("details fixture writer");
                writer
                    .execute_batch(
                        plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA,
                    )
                    .expect("candidate key table");
                writer
                    .execute(
                        "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
                        rusqlite::params![
                            remote.server_id.to_string(),
                            remote.catalogue_epoch.to_string(),
                            envelope.as_stored()
                        ],
                    )
                    .expect("fixture purpose key");
                let probe=json!({"chapters":(0..1024).map(|n|json!({"start_time":n.to_string(),"end_time":(n+1).to_string(),"tags":{"title":"x".repeat(512)}})).collect::<Vec<_>>()}).to_string();
                for file in 1..=if details { 3 } else { 0 } {
                    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,probe_json) VALUES(?1,?2,?4,20,1000,?3)",rusqlite::params![file,source.item,probe,format!("/private/fixture-{file}.mkv")]).expect("bounded details file");
                }
            }
            let art_path = if artwork {
                use plurx_core::{
                    sharing_artwork::{ArtVariant, ReceiverArtReference},
                    sharing_file_locators::FileLocatorKey,
                };
                let envelope = FileLocatorKey::generate_sealed(&receiver.sharing.key, &local)
                    .expect("B fixture purpose material");
                let writer =
                    rusqlite::Connection::open(&receiver_path).expect("B key fixture writer");
                writer
                    .execute_batch(
                        plurx_core::store::sharing_file_locators::CANDIDATE_FILE_LOCATOR_KEY_SCHEMA,
                    )
                    .expect("candidate B key schema");
                writer
                    .execute(
                        "INSERT INTO sharing_file_locator_keys VALUES(1,?1,?2,?3)",
                        rusqlite::params![
                            local.server_id.to_string(),
                            local.catalogue_epoch.to_string(),
                            envelope.as_stored()
                        ],
                    )
                    .expect("B key selection");
                drop(writer);
                let key =
                    FileLocatorKey::open(&receiver.sharing.key, &local, &envelope).expect("B key");
                let (summary, reply) = receiver
                    .sharing
                    .read_catalogue(
                        &receiver,
                        import,
                        user.id,
                        crate::sharing::CatalogueRead::Item(
                            source_id(&source.item.to_string()).expect("item"),
                        ),
                    )
                    .await
                    .expect("fresh pinned Source art resources");
                let crate::sharing::CatalogueReply::Item(details) = reply else {
                    panic!("details");
                };
                let art = details
                    .item
                    .art
                    .into_iter()
                    .find(|art| art.variant == ArtVariant::Original)
                    .expect("fresh Source opaque original");
                Some(
                    key.issue_art(
                        &ReceiverArtReference {
                            item: SharedReference {
                                import_id: import,
                                server_id: remote.server_id,
                                catalogue_epoch: remote.catalogue_epoch,
                                library_id: library.clone(),
                                item_id: source_id(&source.item.to_string()).expect("item"),
                            },
                            user_id: user.id,
                            lifecycle_generation: summary.lifecycle_generation,
                            source: art.resource,
                        },
                        clock_ms(),
                    )
                    .expect("user/import bound B resource")
                    .url(),
                )
            } else {
                None
            };
            let app = super::super::router(receiver.clone()).route(
                "/ordinary/pending",
                get(|| async {
                    Response::new(Body::from_stream(futures_util::stream::pending::<
                        Result<Bytes, std::convert::Infallible>,
                    >()))
                }),
            );
            let body_dropped = Arc::new(AtomicBool::new(false));
            let data_dropped = Arc::new(AtomicBool::new(false));
            let (b_address, captured, stop, served) =
                body_server_app(app, body_dropped.clone(), data_dropped.clone()).await;
            let art_baseline = super::super::shared_artwork::receiver_capacity();
            let path = if let Some(path) = art_path {
                path
            } else if change == 1 {
                format!("/api/v1/shared/imports/{import}/continue-watching?limit=200")
            } else if details {
                format!("/api/v1/shared/imports/{import}/items/{}", source.item)
            } else {
                format!(
                    "/api/v1/shared/imports/{import}/libraries/{}/items?limit=200",
                    source.library
                )
            };
            let mut client = blocked_receiver_client(b_address, &path, token, h2).await;
            let connection = captured.await.expect("accepted B connection");
            await_flag(&body_dropped, true).await;
            assert!(
                !data_dropped.load(Ordering::SeqCst),
                "B DATA blocked h2={h2}/change={change}"
            );
            if artwork {
                assert_eq!(
                    super::super::shared_artwork::receiver_capacity(),
                    (art_baseline.0 - 1, art_baseline.1 - 8193),
                    "actual B artwork bytes held behind DATA"
                );
            }
            let ordinary = if let BlockedReceiverClient::Http2(sender, _, _) = &mut client {
                Some(
                    sender
                        .send_request(
                            Request::builder()
                                .uri("http://fixture/ordinary/pending")
                                .body(Body::empty())
                                .expect("ordinary multiplex request"),
                        )
                        .await
                        .expect("ordinary multiplex response")
                        .into_body(),
                )
            } else {
                None
            };
            if change == 0 {
                rusqlite::Connection::open(&source.path)
                    .expect("metadata writer")
                    .execute(
                        "UPDATE items SET title='Fresh changed metadata' WHERE id=?1",
                        [source.item],
                    )
                    .expect("benign metadata update");
                let (_, fresh) = receiver
                    .sharing
                    .read_catalogue(
                        &receiver,
                        import,
                        user.id,
                        crate::sharing::CatalogueRead::Page {
                            library: library.clone(),
                            parent: None,
                            q: String::new(),
                            cursor: None,
                            limit: 200,
                            sort: Default::default(),
                        },
                    )
                    .await
                    .expect("full fresh read despite populated cache");
                let crate::sharing::CatalogueReply::Page(fresh) = fresh else {
                    panic!("page reply");
                };
                assert_eq!(
                    fresh
                        .items
                        .iter()
                        .find(|item| item.item_id.as_str() == source.item.to_string())
                        .expect("current item")
                        .title,
                    "Fresh changed metadata",
                    "cache must replace changed fresh bytes"
                );
                // Both real credential rotation and assignment/endpoint additions
                // preserve captured effective tuples. No counter-only revocation.
                let active = receiver
                    .store
                    .sharing_import(import)
                    .await
                    .expect("load")
                    .expect("active");
                receiver
                    .sharing
                    .resume_rotation(&receiver, active, true)
                    .await
                    .expect("real pinned benign credential rotation");
                receiver
                    .store
                    .assign_share_viewers(
                        import,
                        2,
                        vec![
                            Assignment {
                                library_id: library.clone(),
                                user_id: user.id,
                            },
                            Assignment {
                                library_id: source_id(&source.private.to_string()).expect("ID"),
                                user_id: user.id,
                            },
                        ],
                        1003,
                    )
                    .await
                    .expect("benign assignment expansion");
                receiver
                    .store
                    .set_sharing_import_endpoints(import, 1, vec![endpoint], None, 1004)
                    .await
                    .expect("benign endpoint refresh");
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                assert!(
                    !connection.0.is_cancelled(),
                    "benign changes preserve accepted B response"
                );
                assert!(!data_dropped.load(Ordering::SeqCst));
            }
            match change {
                0 => source
                    .state
                    .store
                    .revoke_share(source.grant, 2000)
                    .await
                    .expect("Source grant revoke"),
                1 => {
                    let grant = source
                        .state
                        .store
                        .sharing_exports(None)
                        .await
                        .expect("exports")
                        .remove(0)
                        .grant;
                    source
                        .state
                        .store
                        .share_scope(
                            source.grant,
                            grant.mutation_generation,
                            vec![source.private],
                            2000,
                        )
                        .await
                        .expect("Source scope loss");
                }
                2 => {
                    rusqlite::Connection::open(&source.path)
                        .expect("Source writer")
                        .execute(
                            "UPDATE items SET library_id=?1 WHERE id=?2",
                            rusqlite::params![source.private, source.item],
                        )
                        .expect("Source item move");
                }
                3 => {
                    rusqlite::Connection::open(&source.path)
                        .expect("Source writer")
                        .execute("DELETE FROM files WHERE id=1", [])
                        .expect("Source file delete");
                }
                4 => {
                    rusqlite::Connection::open(&source.path)
                        .expect("Source writer")
                        .execute("UPDATE files SET item_id=?1 WHERE id=1", [source.item + 1])
                        .expect("Source file move");
                }
                5 => {
                    assert!(receiver
                        .store
                        .delete_token(&hash)
                        .await
                        .expect("B login revoke"));
                }
                6 => receiver
                    .store
                    .disable_share_import(import, 2000)
                    .await
                    .expect("B import loss"),
                7 => {
                    receiver
                        .store
                        .assign_share_viewers(import, 2, Vec::new(), 2000)
                        .await
                        .expect("B assignment loss");
                }
                9 => source
                    .state
                    .store
                    .revoke_share(source.grant, clock_ms())
                    .await
                    .expect("art grant loss"),
                10 => {
                    rusqlite::Connection::open(&source.path)
                        .expect("writer")
                        .execute("DELETE FROM items WHERE id=?1", [source.item])
                        .expect("art item delete");
                }
                11 => {
                    rusqlite::Connection::open(&source.path)
                        .expect("writer")
                        .execute(
                            "UPDATE items SET library_id=?1 WHERE id=?2",
                            rusqlite::params![source.private, source.item],
                        )
                        .expect("art item move");
                }
                12 => {
                    assert!(receiver
                        .store
                        .delete_token(&hash)
                        .await
                        .expect("art B login loss"));
                }
                13 => receiver
                    .store
                    .disable_share_import(import, clock_ms())
                    .await
                    .expect("art B import loss"),
                14 => {
                    receiver
                        .store
                        .assign_share_viewers(import, 2, Vec::new(), clock_ms())
                        .await
                        .expect("art B assignment loss");
                }
                15 => {
                    source
                        .state
                        .store
                        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
                        .await
                        .expect("art Source offline");
                }
                _ => {
                    assert!(
                        receiver.sharing.catalogue_cache_entries() > 0,
                        "fresh metadata populated cache"
                    );
                    source
                        .state
                        .store
                        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
                        .await
                        .expect("Source unavailable");
                    assert!(
                        receiver
                            .sharing
                            .read_catalogue(
                                &receiver,
                                import,
                                user.id,
                                crate::sharing::CatalogueRead::Page {
                                    library: library.clone(),
                                    parent: None,
                                    q: String::new(),
                                    cursor: None,
                                    limit: 200,
                                    sort: Default::default(),
                                }
                            )
                            .await
                            .is_err(),
                        "cached metadata cannot replace fresh Source authority"
                    );
                }
            }
            // A delivered B response is never re-observed; each change
            // reaches the next response's own authority point instead.
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            assert!(
                !connection.0.is_cancelled(),
                "no monitor re-authorizes a delivered B response"
            );
            drop(ordinary);
            release_receiver_client(client).await;
            await_flag(&data_dropped, true).await;
            assert_eq!(
                receiver.sharing.scope_control_available(),
                32,
                "B control permit cleanup"
            );
            assert_eq!(
                SCOPE_CONTROL.available_permits(),
                32,
                "Source control permit cleanup"
            );
            if artwork {
                tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    while super::super::shared_artwork::receiver_capacity() != art_baseline {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("B art bytes return their lease once released");
            }
            stop.send(()).expect("stop B");
            assert_eq!(
                served.await.expect("B task").expect("B result"),
                crate::HttpDrain::Complete
            );
            source_stop.send(()).expect("stop Source");
            source_task
                .await
                .expect("Source task")
                .expect("Source result");
        }
    }
}

/// Actual pinned Source read and per-response authority for an administrator
/// whose import has no viewer assignments. This is an isolated CGNAT fixture.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires disposable CGNAT network and PLURX_SHARING_FIXTURE_IP"]
async fn sharing_admin_pinned_library_read_bootstraps_empty_matrix_and_fences_connection() {
    use plurx_core::{
        config::{SharingEgressConfig, SharingNetworkConfig},
        secrets::SharingSecretPurpose,
        sharing_tls::{LiveNodeTls, SharingTlsListener},
        store::SqliteStore,
    };
    let _serial = BODY_FIXTURES.lock().await;
    let address: std::net::IpAddr = std::env::var("PLURX_SHARING_FIXTURE_IP")
        .expect("explicit CGNAT")
        .parse()
        .expect("address");
    assert!(is_tailnet_address(address));
    for h2 in [false, true] {
        for loss in 0..5 {
            let source = body_fixture().await;
            let tls_dir = tempfile::tempdir().expect("Source TLS fixture");
            let tls = Arc::new(
                LiveNodeTls::open(&tls_dir.path().join("tls"), clock_ms() / 1000)
                    .expect("Source TLS"),
            );
            let (pin, _) = tls.status().expect("Source SPKI");
            let listener = tokio::net::TcpListener::bind((address, 0))
                .await
                .expect("Source CGNAT listener");
            let endpoint = Endpoint {
                ipv4: match address {
                    std::net::IpAddr::V4(ip) => ip,
                    _ => panic!("IPv4 fixture"),
                },
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: listener.local_addr().expect("Source address").port(),
                spki_sha256: pin,
            };
            let (source_stop, source_stopped) = tokio::sync::oneshot::channel();
            let source_task = tokio::spawn(crate::serve_http(
                SharingTlsListener::new(listener, tls),
                sharing::peer_router(source.state.clone()),
                async move {
                    let _ = source_stopped.await;
                },
                crate::HTTP_TIMEOUTS,
            ));
            let receiver_dir = tempfile::tempdir().expect("B fixture");
            let receiver_path = receiver_dir.path().join("receiver.sqlite");
            let (_, mut receiver) = super::super::tests::test_app_with_state();
            receiver.store = Arc::new(SqliteStore::open(&receiver_path).expect("B Store"));
            receiver.sharing = Arc::new(crate::sharing::SharingManager::new(
                receiver.sharing.key.clone(),
                receiver_dir.path().join("unused-tls"),
                SharingNetworkConfig {
                    bind: "127.0.0.1:32444".parse().expect("unused bind"),
                    egress: SharingEgressConfig::LocalAddress { address },
                    ..SharingNetworkConfig::default()
                },
            ));
            receiver
                .store
                .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
                .await
                .expect("enable B");
            let user = receiver
                .store
                .create_user("receiver-library-admin", "synthetic-hash", true)
                .await
                .expect("viewer");
            let token = "synthetic-receiver-current-login";
            let hash = plurx_core::auth::hash_token(token);
            receiver
                .store
                .create_token(&hash, user.id, None)
                .await
                .expect("login");
            let local = receiver
                .store
                .sharing_identity(1000)
                .await
                .expect("B identity");
            let remote = source
                .state
                .store
                .sharing_identity(1000)
                .await
                .expect("Source identity");
            rusqlite::Connection::open(&source.path)
                .expect("Source fixture writer")
                .execute(
                    "UPDATE sharing_exports SET recipient_server_id=?1 WHERE id=?2",
                    rusqlite::params![local.server_id.to_string(), source.grant.to_string()],
                )
                .expect("bind grant to actual B identity");
            let import = uuid::Uuid::new_v4();
            let credential = crate::sharing::ImportCredential::encode(
                &source.secret,
                uuid::Uuid::new_v4(),
                1000,
                "Fixture B",
                2000,
                None,
            )
            .expect("closed credential");
            assert_eq!(
                receiver
                    .store
                    .create_share_import(NewImport {
                        id: import,
                        source: remote.clone(),
                        source_name: "Fixture Source".into(),
                        claim_id: uuid::Uuid::new_v4(),
                        credential: receiver
                            .sharing
                            .key
                            .seal_sharing(
                                SharingSecretPurpose::Credential,
                                local.server_id,
                                import,
                                credential.expose()
                            )
                            .expect("seal credential"),
                        claim_secret: receiver
                            .sharing
                            .key
                            .seal_sharing(
                                SharingSecretPurpose::Claim,
                                local.server_id,
                                import,
                                "synthetic-claim"
                            )
                            .expect("seal claim"),
                        endpoints: vec![endpoint.clone()],
                        now_ms: 1000
                    })
                    .await
                    .expect("B import"),
                ImportOutcome::Created
            );
            receiver
                .store
                .settle_share_claim(import, source.grant, true, 1001)
                .await
                .expect("active B import");

            let snapshot = receiver
                .store
                .sharing_import_assignments(import)
                .await
                .expect("snapshot")
                .expect("import");
            assert!(snapshot.assignments.is_empty());
            let (summary, libraries) = receiver
                .sharing
                .read_admin_libraries(&receiver, import, user.id, &hash)
                .await
                .expect("actual fresh pinned admin read");
            assert_eq!(summary.id, import);
            assert_eq!(libraries.len(), 1);
            assert_eq!(libraries[0].library_id.as_str(), source.library.to_string());
            assert!(
                receiver
                    .sharing
                    .read_catalogue(
                        &receiver,
                        import,
                        user.id,
                        crate::sharing::CatalogueRead::Libraries
                    )
                    .await
                    .is_err(),
                "admin does not gain viewer authority"
            );
            let app = super::super::router(receiver.clone());
            let body_dropped = Arc::new(AtomicBool::new(false));
            let data_dropped = Arc::new(AtomicBool::new(false));
            let (b_address, captured, stop, served) =
                body_server_app(app, body_dropped.clone(), data_dropped.clone()).await;
            let path = format!("/api/v1/sharing/imports/{import}/libraries");
            let client = blocked_receiver_client(b_address, &path, token, h2).await;
            let connection = captured.await.expect("accepted B connection");
            await_flag(&body_dropped, true).await;
            match loss {
                0 => {
                    receiver
                        .store
                        .set_admin(user.id, false)
                        .await
                        .expect("demote current admin");
                }
                1 => {
                    assert!(receiver.store.delete_token(&hash).await.expect("logout"));
                }
                2 => receiver
                    .store
                    .disable_share_import(import, 1003)
                    .await
                    .expect("disconnect"),
                3 => source
                    .state
                    .store
                    .revoke_share(source.grant, 1003)
                    .await
                    .expect("Source revoke"),
                4 => receiver
                    .store
                    .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
                    .await
                    .expect("sharing off"),
                _ => unreachable!(),
            }
            // The delivered admin read is not re-observed; the loss is
            // enforced by the next read's own authority point.
            let refused = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .expect("fresh B client")
                .get(format!("http://{b_address}{path}"))
                .header("authorization", format!("Bearer {token}"))
                .send()
                .await
                .expect("fresh admin read");
            assert!(!refused.status().is_success(), "loss {loss}");
            assert!(!connection.0.is_cancelled());
            release_receiver_client(client).await;
            stop.send(()).expect("stop B");
            assert_eq!(
                served.await.expect("B task").expect("B server"),
                crate::HttpDrain::Complete
            );
            source_stop.send(()).expect("stop Source");
            source_task
                .await
                .expect("Source task")
                .expect("Source server");
        }
    }
}

const OFFLINE_VIEWER_TOKEN: &str = "synthetic-continue-login";

/// B with one viewer assigned a library, and part-way through a title, on each
/// of two active imports whose Sources cannot be reached.
async fn two_offline_sources() -> (AppState, i64, Vec<uuid::Uuid>) {
    use plurx_core::{
        secrets::SharingSecretPurpose,
        store::sharing_catalogue::{RemoteWatch, RemoteWatchUpdate},
    };
    let (_, state) = super::super::tests::test_app_with_state();
    state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("enable B");
    let user = state
        .store
        .create_user("continue-current-viewer", "synthetic-hash", false)
        .await
        .expect("viewer");
    let token = OFFLINE_VIEWER_TOKEN;
    state
        .store
        .create_token(&plurx_core::auth::hash_token(token), user.id, None)
        .await
        .expect("login");
    let local = state
        .store
        .sharing_identity(1000)
        .await
        .expect("B identity");
    let mut imports = Vec::new();
    for n in 1..=2 {
        let import = uuid::Uuid::new_v4();
        let secret = new_secret().expect("synthetic credential");
        let credential = crate::sharing::ImportCredential::encode(
            &secret,
            uuid::Uuid::new_v4(),
            1000,
            "Fixture B",
            2000,
            None,
        )
        .expect("closed credential");
        state
            .store
            .create_share_import(NewImport {
                id: import,
                source: SharingIdentity {
                    server_id: uuid::Uuid::new_v4(),
                    catalogue_epoch: uuid::Uuid::new_v4(),
                    created_at_ms: 1000,
                },
                source_name: format!("B configured Source {n}"),
                claim_id: uuid::Uuid::new_v4(),
                credential: state
                    .sharing
                    .key
                    .seal_sharing(
                        SharingSecretPurpose::Credential,
                        local.server_id,
                        import,
                        credential.expose(),
                    )
                    .expect("seal"),
                claim_secret: state
                    .sharing
                    .key
                    .seal_sharing(
                        SharingSecretPurpose::Claim,
                        local.server_id,
                        import,
                        "synthetic-claim",
                    )
                    .expect("claim"),
                endpoints: vec![Endpoint {
                    ipv4: "100.101.102.103".parse().expect("fixture IP"),
                    ipv6: None,
                    ts_fqdn: "offline.fixture.ts.net".into(),
                    port: 1,
                    spki_sha256: "a".repeat(64),
                }],
                now_ms: 1000,
            })
            .await
            .expect("import");
        state
            .store
            .settle_share_claim(import, uuid::Uuid::new_v4(), true, 1001)
            .await
            .expect("active import");
        state
            .store
            .assign_share_viewers(
                import,
                1,
                vec![Assignment {
                    library_id: source_id("12").expect("ID"),
                    user_id: user.id,
                }],
                1002,
            )
            .await
            .expect("assignment");
        state
            .store
            .save_remote_watch(RemoteWatchUpdate {
                import_id: import,
                library_id: source_id("12").expect("ID"),
                item_id: source_id("9007199254740993").expect("ID"),
                user_id: user.id,
                lifecycle_generation: 1,
                assignment_generation: 2,
                progress: RemoteWatch {
                    position_ms: n * 1000,
                    duration_ms: Some(60000),
                    watched: false,
                    sequence: n,
                    updated_at_ms: 1000 + n,
                },
            })
            .await
            .expect("B history");
        imports.push(import);
    }
    (state, user.id, imports)
}

async fn offline_viewer_get(app: &Router, path: &str) -> (StatusCode, Value) {
    let connection = crate::SharingConnectionCancellation::new();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {OFFLINE_VIEWER_TOKEN}"))
                .extension(connection.clone())
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, serde_json::from_slice(&bytes).expect("JSON"))
}

/// The list is B's own assignments, so a Source that is away hides neither its
/// own row nor another Source's; only B's authority decides what is listed.
#[tokio::test]
async fn sharing_assigned_libraries_list_answers_while_sources_are_away() {
    let _serial = BODY_FIXTURES.lock().await;
    let (state, user, imports) = two_offline_sources().await;
    let app = super::super::router(state.clone());
    let path = "/api/v1/shared/libraries";
    let (status, list) = offline_viewer_get(&app, path).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let rows = list["libraries"].as_array().expect("libraries");
    assert_eq!(rows.len(), 2);
    for import in &imports {
        let row = rows
            .iter()
            .find(|row| row["import_id"] == json!(import))
            .expect("every assigned import is listed");
        assert_eq!(row["library_id"], "12");
        assert_eq!(row["availability"], "unverified");
        // Which Source is away is learned from its own route.
        let (status, _) =
            offline_viewer_get(&app, &format!("/api/v1/shared/imports/{import}/libraries")).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    let captured = state
        .store
        .sharing_imports()
        .await
        .expect("imports")
        .into_iter()
        .find(|import| import.id == imports[0])
        .expect("import");
    // The first import's library moves to another account.
    let other = state
        .store
        .create_user("other-viewer", "synthetic-hash", false)
        .await
        .expect("other viewer");
    state
        .store
        .assign_share_viewers(
            imports[0],
            2,
            vec![Assignment {
                library_id: source_id("12").expect("ID"),
                user_id: other.id,
            }],
            2000,
        )
        .await
        .expect("move assignment");
    let (status, list) = offline_viewer_get(&app, path).await;
    assert_eq!(status, StatusCode::OK);
    let rows = list["libraries"].as_array().expect("libraries");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["import_id"], json!(imports[1]));
    // An assignment lost while the list was being built still refuses it.
    let lost = receiver_scope(
        &captured,
        vec![source_id("12").expect("ID")],
        Vec::new(),
        Vec::new(),
    )
    .expect("captured scope")
    .scope;
    assert!(receiver_json_scoped(
        &state,
        OFFLINE_VIEWER_TOKEN,
        user,
        vec![lost],
        Vec::new(),
        json!({}),
    )
    .await
    .is_err());
    state
        .store
        .delete_token(&plurx_core::auth::hash_token(OFFLINE_VIEWER_TOKEN))
        .await
        .expect("logout");
    let (status, _) = offline_viewer_get(&app, path).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sharing_continue_http_keeps_offline_groups_separate_without_stale_titles() {
    let _serial = BODY_FIXTURES.lock().await;
    let (state, _, imports) = two_offline_sources().await;
    let token = OFFLINE_VIEWER_TOKEN;
    let app = super::super::router(state.clone());
    let call = |path: String| {
        let app = app.clone();
        async move { offline_viewer_get(&app, &path).await }
    };
    let start = std::time::Instant::now();
    let (status, index) = call("/api/v1/shared/continue-watching".into()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(index["groups"].as_array().expect("groups").len(), 2);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(1),
        "local group index never waits for Source network"
    );
    assert_eq!(index["groups"][0]["count"], 1);
    assert!(index["groups"][0].get("items").is_none());
    for import in &imports {
        let (status, group) =
            call(format!("/api/v1/shared/imports/{import}/continue-watching")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(group["availability"], "unavailable");
        assert_eq!(group["count"], 1);
        assert_eq!(group["items"], json!([]));
        assert!(group["source_name"]
            .as_str()
            .expect("B label")
            .starts_with("B configured"));
        assert!(!group.to_string().contains("synthetic-continue-login"));
    }
    let (status, _) = call("/api/v1/shared/continue-watching?limit=201".into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call("/api/v1/shared/continue-watching?path=injected".into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    state
        .store
        .assign_share_viewers(imports[0], 2, Vec::new(), 2000)
        .await
        .expect("remove assignment");
    let (status, index) = call("/api/v1/shared/continue-watching".into()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(index["groups"].as_array().expect("groups").len(), 1);
    state
        .store
        .delete_token(&plurx_core::auth::hash_token(token))
        .await
        .expect("logout");
    let (status, _) = call("/api/v1/shared/continue-watching".into()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// The Source's own batch route, without the pinned connection in between.
struct RoutedSource<'a>(&'a BodyFixture, usize);
impl crate::sharing::series_titles::ParentRead for RoutedSource<'_> {
    async fn read(
        &mut self,
        batch: MetadataBatch,
    ) -> Result<plurx_core::sharing_catalogue::CataloguePeerBatch, crate::sharing_client::PeerError>
    {
        self.1 += 1;
        let request = Request::post("/sharing/v1/items:batch")
            .header(
                "authorization",
                format!("CinemaShare {}", self.0.secret.expose()),
            )
            .extension(crate::SharingConnectionCancellation::new())
            .body(Body::from(serde_json::to_vec(&batch).expect("batch")))
            .expect("request");
        let response = sharing::peer_router(self.0.state.clone())
            .oneshot(request)
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.expect("body");
        Ok(serde_json::from_slice(&body.to_bytes()).expect("closed Source batch"))
    }
}

#[tokio::test]
async fn sharing_series_titles_come_from_the_sources_own_batch_route() {
    use crate::sharing::series_titles::{series_titles, ParentRead};
    use plurx_core::domain::{ItemKind, NewItem};
    let _serial = BODY_FIXTURES.lock().await;
    let source = body_fixture().await;
    let add = |library_id, kind, parent_id, title: &str| {
        let store = source.state.store.clone();
        let item = NewItem {
            library_id,
            kind,
            parent_id,
            title: title.into(),
            year: None,
            season_number: None,
            episode_number: None,
        };
        async move {
            let id = store.insert_item(&item).await.expect("Source item");
            (id, source_id(&id.to_string()).expect("ID"))
        }
    };
    let (shared, private) = (source.library, source.private);
    let (show, show_id) = add(shared, ItemKind::Show, None, "Northfield").await;
    let (season, _) = add(shared, ItemKind::Season, Some(show), "Season 1").await;
    let (_, first) = add(shared, ItemKind::Episode, Some(season), "The Ferry").await;
    let (_, second) = add(shared, ItemKind::Episode, Some(season), "The Weir").await;
    let (_, orphan) = add(shared, ItemKind::Episode, None, "Orphan").await;
    let (hidden, _) = add(private, ItemKind::Show, None, "Withheld series").await;
    let (hidden, _) = add(shared, ItemKind::Season, Some(hidden), "Season 1").await;
    let (_, ungranted) = add(shared, ItemKind::Episode, Some(hidden), "Ungranted").await;

    let mut reader = RoutedSource(&source, 0);
    let episodes = [&first, &second, &orphan, &ungranted];
    let items = reader
        .read(MetadataBatch {
            item_ids: episodes.into_iter().cloned().collect(),
        })
        .await
        .expect("the reply's own batch")
        .items
        .into_iter()
        .map(|entry| entry.item.expect("shared episode"))
        .collect::<Vec<_>>();
    let library = source_id(&shared.to_string()).expect("ID");
    let titles = series_titles(
        &mut reader,
        &items.iter().collect::<Vec<_>>(),
        std::slice::from_ref(&library),
    )
    .await;
    assert_eq!(reader.1, 3, "items, seasons, shows");

    let mut proven = Vec::new();
    let named = episodes.map(|episode| {
        let mut value = json!({});
        proven.push((library.clone(), episode.clone()));
        name_series(&mut value, episode, &titles, &mut proven);
        value
    });
    let northfield = json!({"show_title":"Northfield"});
    assert_eq!(
        named,
        [northfield.clone(), northfield, json!({}), json!({})]
    );
    // The show is proven once with the reply, however many episodes name it.
    assert_eq!(proven.len(), episodes.len() + 1);
    assert_eq!(proven.iter().filter(|(_, id)| *id == show_id).count(), 1);
}

/// A real pinned Source answers B's Continue Watching and detail reads. The
/// Source's routes are the deployed ones; only its batch answers can be made
/// to fail or stall, from the `refuse_from`th batch of a call on.
#[tokio::test]
#[ignore = "requires disposable CGNAT network and PLURX_SHARING_FIXTURE_IP"]
async fn sharing_continue_and_detail_name_an_episodes_series_from_a_pinned_source() {
    use plurx_core::{
        config::{SharingEgressConfig, SharingNetworkConfig},
        domain::{ItemKind, NewItem},
        secrets::SharingSecretPurpose,
        sharing_catalogue_details::CatalogueRevisionKey,
        sharing_tls::{LiveNodeTls, SharingTlsListener},
        store::sharing_catalogue::{RemoteWatch, RemoteWatchUpdate},
    };
    use std::sync::atomic::AtomicUsize;
    let _serial = BODY_FIXTURES.lock().await;
    let address: std::net::IpAddr = std::env::var("PLURX_SHARING_FIXTURE_IP")
        .expect("explicit disposable CGNAT address")
        .parse()
        .expect("numeric address");
    assert!(is_tailnet_address(address));
    let std::net::IpAddr::V4(ipv4) = address else {
        panic!("IPv4 fixture")
    };

    let source = body_fixture().await;
    let add = |library_id, kind, parent_id, title: &str| {
        let store = source.state.store.clone();
        let item = NewItem {
            library_id,
            kind,
            parent_id,
            title: title.into(),
            year: None,
            season_number: (kind != ItemKind::Show).then_some(1),
            episode_number: (kind == ItemKind::Episode).then_some(7),
        };
        async move { store.insert_item(&item).await.expect("Source item") }
    };
    let (shared, private) = (source.library, source.private);
    let show = add(shared, ItemKind::Show, None, "Northfield").await;
    let season = add(shared, ItemKind::Season, Some(show), "Season 1").await;
    let first = add(shared, ItemKind::Episode, Some(season), "The Ferry").await;
    let second = add(shared, ItemKind::Episode, Some(season), "The Weir").await;
    let orphan = add(shared, ItemKind::Episode, None, "Orphan").await;
    let hidden_show = add(private, ItemKind::Show, None, "Withheld series").await;
    let hidden_season = add(shared, ItemKind::Season, Some(hidden_show), "Season 1").await;
    let ungranted = add(shared, ItemKind::Episode, Some(hidden_season), "Ungranted").await;

    let remote = source
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("Source identity");
    let envelope = CatalogueRevisionKey::generate_sealed(&source.state.sharing.key, remote.clone())
        .expect("revision fixture key");
    let writer = rusqlite::Connection::open(&source.path).expect("Source fixture writer");
    writer
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA)
        .expect("candidate key table");
    writer
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                remote.server_id.to_string(),
                remote.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("fixture purpose key");

    let batches = Arc::new(AtomicUsize::new(0));
    let refuse_from = Arc::new(AtomicUsize::new(usize::MAX));
    let stall = Arc::new(AtomicBool::new(false));
    let routes = {
        let (batches, refuse_from, stall) = (batches.clone(), refuse_from.clone(), stall.clone());
        sharing::peer_router(source.state.clone()).layer(middleware::from_fn(
            move |request: Request<Body>, next: Next| {
                let (batches, refuse_from, stall) =
                    (batches.clone(), refuse_from.clone(), stall.clone());
                async move {
                    if request.uri().path() == "/sharing/v1/items:batch"
                        && batches.fetch_add(1, Ordering::SeqCst) + 1
                            >= refuse_from.load(Ordering::SeqCst)
                    {
                        if stall.load(Ordering::SeqCst) {
                            std::future::pending::<()>().await;
                        }
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    next.run(request).await
                }
            },
        ))
    };
    let tls_dir = tempfile::tempdir().expect("Source TLS fixture");
    let tls = Arc::new(
        LiveNodeTls::open(&tls_dir.path().join("tls"), clock_ms() / 1000).expect("Source TLS"),
    );
    let (pin, _) = tls.status().expect("Source SPKI");
    let listener = tokio::net::TcpListener::bind((address, 0))
        .await
        .expect("Source CGNAT listener");
    let endpoint = Endpoint {
        ipv4,
        ipv6: None,
        ts_fqdn: "source.fixture.ts.net".into(),
        port: listener.local_addr().expect("Source address").port(),
        spki_sha256: pin,
    };
    let served = tokio::spawn(crate::serve_http(
        SharingTlsListener::new(listener, tls),
        routes,
        std::future::pending(),
        crate::HTTP_TIMEOUTS,
    ));

    let receiver_dir = tempfile::tempdir().expect("B fixture");
    let (_, mut receiver) = super::super::tests::test_app_with_state();
    receiver.sharing = Arc::new(crate::sharing::SharingManager::new(
        receiver.sharing.key.clone(),
        receiver_dir.path().join("unused-tls"),
        SharingNetworkConfig {
            bind: "127.0.0.1:32444".parse().expect("unused bind"),
            egress: SharingEgressConfig::LocalAddress { address },
            ..SharingNetworkConfig::default()
        },
    ));
    receiver
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("enable B");
    let user = receiver
        .store
        .create_user("series-viewer", "synthetic-hash", false)
        .await
        .expect("viewer");
    let token = "synthetic-series-login";
    receiver
        .store
        .create_token(&plurx_core::auth::hash_token(token), user.id, None)
        .await
        .expect("login");
    let local = receiver
        .store
        .sharing_identity(1000)
        .await
        .expect("B identity");
    writer
        .execute(
            "UPDATE sharing_exports SET recipient_server_id=?1 WHERE id=?2",
            rusqlite::params![local.server_id.to_string(), source.grant.to_string()],
        )
        .expect("bind grant to B");
    drop(writer);
    let import = uuid::Uuid::new_v4();
    let credential = crate::sharing::ImportCredential::encode(
        &source.secret,
        uuid::Uuid::new_v4(),
        1000,
        "Fixture B",
        2000,
        None,
    )
    .expect("closed credential");
    let seal = |purpose, value: &str| {
        receiver
            .sharing
            .key
            .seal_sharing(purpose, local.server_id, import, value)
            .expect("seal")
    };
    receiver
        .store
        .create_share_import(NewImport {
            id: import,
            source: remote,
            source_name: "Fixture Source".into(),
            claim_id: uuid::Uuid::new_v4(),
            credential: seal(SharingSecretPurpose::Credential, credential.expose()),
            claim_secret: seal(SharingSecretPurpose::Claim, "synthetic-claim"),
            endpoints: vec![endpoint],
            now_ms: 1000,
        })
        .await
        .expect("B import");
    receiver
        .store
        .settle_share_claim(import, source.grant, true, 1001)
        .await
        .expect("active B import");
    let library = source_id(&shared.to_string()).expect("ID");
    receiver
        .store
        .assign_share_viewers(
            import,
            1,
            vec![Assignment {
                library_id: library.clone(),
                user_id: user.id,
            }],
            1002,
        )
        .await
        .expect("assignment");
    for (n, item) in [first, second, orphan, ungranted].into_iter().enumerate() {
        receiver
            .store
            .save_remote_watch(RemoteWatchUpdate {
                import_id: import,
                library_id: library.clone(),
                item_id: source_id(&item.to_string()).expect("ID"),
                user_id: user.id,
                lifecycle_generation: 1,
                assignment_generation: 2,
                progress: RemoteWatch {
                    position_ms: 1000,
                    duration_ms: Some(60000),
                    watched: false,
                    sequence: 1,
                    updated_at_ms: 2000 - n as i64,
                },
            })
            .await
            .expect("B history");
    }

    let app = super::super::router(receiver.clone());
    let call = |path: &str| {
        batches.store(0, Ordering::SeqCst);
        let request = Request::builder()
            .uri(format!("/api/v1/shared/imports/{import}/{path}"))
            .header("authorization", format!("Bearer {token}"))
            .extension(crate::SharingConnectionCancellation::new())
            .body(Body::empty())
            .expect("request");
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.expect("response");
            let status = response.status();
            let body = response.into_body().collect().await.expect("body");
            let value: Value = serde_json::from_slice(&body.to_bytes()).expect("JSON");
            assert_eq!(status, StatusCode::OK, "{value}");
            value
        }
    };
    let rows = |reply: &Value| {
        assert_eq!(reply["availability"], "online");
        reply["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|row| {
                (
                    row["item"]["title"].as_str().expect("title").to_owned(),
                    row["item"].get("show_title").cloned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let titled = |named: bool| {
        let series = named.then(|| json!("Northfield"));
        vec![
            ("The Ferry".to_owned(), series.clone()),
            ("The Weir".to_owned(), series),
            ("Orphan".to_owned(), None),
            ("Ungranted".to_owned(), None),
        ]
    };

    let reply = call("continue-watching").await;
    assert_eq!(rows(&reply), titled(true));
    assert!(!reply.to_string().contains("Withheld series"));
    assert_eq!(batches.load(Ordering::SeqCst), 3, "items, seasons, shows");

    let detail = call(&format!("items/{first}")).await;
    assert_eq!(detail["item"]["show_title"], "Northfield");
    assert_eq!(batches.load(Ordering::SeqCst), 2, "season, show");
    for (item, lookups) in [(orphan, 0), (ungranted, 2), (season, 0), (source.item, 0)] {
        let detail = call(&format!("items/{item}")).await;
        assert!(detail["item"].get("show_title").is_none(), "{detail}");
        assert_eq!(batches.load(Ordering::SeqCst), lookups);
    }

    // The first batch is the reply's own; the second and third are the lookups.
    for stalled in [false, true] {
        stall.store(stalled, Ordering::SeqCst);
        for from in [2, 3] {
            refuse_from.store(from, Ordering::SeqCst);
            let started = std::time::Instant::now();
            assert_eq!(rows(&call("continue-watching").await), titled(false));
            assert!(started.elapsed() < std::time::Duration::from_secs(4));
        }
        refuse_from.store(1, Ordering::SeqCst);
        let detail = call(&format!("items/{first}")).await;
        assert_eq!(detail["item"]["title"], "The Ferry");
        assert!(detail["item"].get("show_title").is_none());
    }
    served.abort();
}

#[tokio::test]
async fn sharing_current_scope_http_checks_recipient_tuples_and_control_capacity() {
    let _serial = BODY_FIXTURES.lock().await;
    let fixture = body_fixture().await;
    let identity = fixture
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("identity");
    let grant = fixture
        .state
        .store
        .sharing_grant_status(&secret_hash(SecretDomain::Grant, &fixture.secret))
        .await
        .expect("status")
        .expect("grant")
        .grant;
    let scope = plurx_core::sharing_catalogue_details::SourceScopeRequest {
        server_id: identity.server_id,
        catalogue_epoch: identity.catalogue_epoch,
        grant_id: fixture.grant,
        recipient_server_id: grant.recipient_server_id,
        libraries: vec![source_id(&fixture.library.to_string()).expect("ID")],
        items: vec![plurx_core::sharing_catalogue_details::SourceScopeItem {
            library_id: source_id(&fixture.library.to_string()).expect("ID"),
            item_id: source_id(&fixture.item.to_string()).expect("ID"),
        }],
        files: Vec::new(),
    };
    let router = sharing::peer_router(fixture.state.clone());
    let request = |body: Vec<u8>| {
        Request::builder()
            .method("POST")
            .uri("/sharing/v1/current-scope")
            .header(
                "authorization",
                format!("CinemaShare {}", fixture.secret.expose()),
            )
            .body(Body::from(body))
            .expect("request")
    };
    for changed in 0..5 {
        let mut scope = scope.clone();
        match changed {
            1 => scope.recipient_server_id = uuid::Uuid::new_v4(),
            2 => scope.server_id = uuid::Uuid::new_v4(),
            3 => scope.grant_id = uuid::Uuid::new_v4(),
            4 => scope.items[0].library_id = source_id(&fixture.private.to_string()).expect("ID"),
            _ => {}
        }
        let response = router
            .clone()
            .oneshot(request(serde_json::to_vec(&scope).expect("scope")))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("closed response"),
            json!({"authorized":changed==0})
        );
    }
    let full = SCOPE_CONTROL
        .clone()
        .try_acquire_many_owned(32)
        .expect("control cap");
    assert_eq!(
        router
            .clone()
            .oneshot(request(serde_json::to_vec(&scope).expect("scope")))
            .await
            .expect("response")
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    drop(full);
    assert_eq!(
        router
            .clone()
            .oneshot(request(vec![b' '; 32 * 1024 + 1]))
            .await
            .expect("response")
            .status(),
        StatusCode::BAD_REQUEST
    );
    fixture
        .state
        .store
        .revoke_share(fixture.grant, 2000)
        .await
        .expect("revoke");
    assert_eq!(
        router
            .oneshot(request(serde_json::to_vec(&scope).expect("scope")))
            .await
            .expect("response")
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(SCOPE_CONTROL.available_permits(), 32);
}

#[tokio::test]
async fn sharing_catalogue_http_requires_live_grant_and_qualified_order_maintenance() {
    let (_, state) = super::super::tests::test_app_with_state();
    state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("enable candidate routes");
    let router = sharing::peer_router(state.clone());
    let response = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/sharing/v1/libraries")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .expect("private response"),
        "no-store"
    );
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Exported movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/source/private/path".into()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    state
        .store
        .sharing_identity(clock_ms())
        .await
        .expect("identity");
    let secret = new_secret().expect("grant secret");
    let invitation = uuid::Uuid::new_v4();
    let grant = uuid::Uuid::new_v4();
    let now = clock_ms();
    state
        .store
        .create_share_invitation(InvitationRecord {
            id: invitation,
            token_hash: "a".repeat(64),
            library_ids: vec![library],
            created_at_ms: now,
            expires_at_ms: now + 60000,
        })
        .await
        .expect("invitation");
    state
        .store
        .claim_share(ShareClaim {
            invitation_id: invitation,
            invitation_hash: "a".repeat(64),
            claim_id: uuid::Uuid::new_v4(),
            grant_id: grant,
            recipient_server_id: uuid::Uuid::new_v4(),
            recipient_name: "Receiver".into(),
            credential_hash: secret_hash(SecretDomain::Grant, &secret),
            now_ms: now,
        })
        .await
        .expect("claim");
    state
        .store
        .approve_share(grant, 1, now)
        .await
        .expect("approve");
    for (method, path, body) in [
        ("GET", "/sharing/v1/libraries".to_owned(), ""),
        ("GET", format!("/sharing/v1/libraries/{library}/items"), ""),
        ("GET", "/sharing/v1/items/1".to_owned(), ""),
        ("GET", "/sharing/v1/items/1/children".to_owned(), ""),
        (
            "POST",
            "/sharing/v1/items:batch".to_owned(),
            "{\"item_ids\":[\"1\"]}",
        ),
    ] {
        let response = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("CinemaShare {}", secret.expose()))
                    .body(Body::from(body))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "missing candidate must fail closed"
        );
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("bounded body")
            .to_bytes();
        let text = std::str::from_utf8(&bytes).expect("error JSON");
        assert!(!text.contains("Exported movies"));
        assert!(!text.contains("/source/private/path"));
        assert!(text.contains("sharing_authority_unavailable"));
    }
}
#[tokio::test]
async fn sharing_catalogue_page_failures_keep_typed_reopen_and_absence_results() {
    use crate::sharing_client::PeerError;
    async fn typed(error: ApiError) -> (StatusCode, String) {
        let response = error.into_response();
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("typed body")
            .to_bytes();
        let value: Value = serde_json::from_slice(&body).expect("typed JSON");
        (
            status,
            value["code"].as_str().unwrap_or_default().to_owned(),
        )
    }
    for (error, cursor, status, code) in [
        (
            PeerError::Rejected(StatusCode::GONE),
            true,
            StatusCode::GONE,
            "sharing_cursor_expired",
        ),
        (
            PeerError::Rejected(StatusCode::CONFLICT),
            true,
            StatusCode::CONFLICT,
            "sharing_query_changed",
        ),
        (
            PeerError::Rejected(StatusCode::BAD_REQUEST),
            true,
            StatusCode::BAD_REQUEST,
            "sharing_cursor_invalid",
        ),
        (
            PeerError::Rejected(StatusCode::BAD_REQUEST),
            false,
            StatusCode::SERVICE_UNAVAILABLE,
            "sharing_source_unavailable",
        ),
        (
            PeerError::Rejected(StatusCode::NOT_FOUND),
            true,
            StatusCode::NOT_FOUND,
            "sharing_not_found",
        ),
        (
            PeerError::Authentication,
            false,
            StatusCode::NOT_FOUND,
            "sharing_not_found",
        ),
        (
            PeerError::Rejected(StatusCode::TOO_MANY_REQUESTS),
            true,
            StatusCode::TOO_MANY_REQUESTS,
            "sharing_metadata_capacity",
        ),
        (
            PeerError::Unavailable,
            true,
            StatusCode::SERVICE_UNAVAILABLE,
            "sharing_source_unavailable",
        ),
        (
            PeerError::IdentityMismatch,
            true,
            StatusCode::SERVICE_UNAVAILABLE,
            "sharing_source_unavailable",
        ),
    ] {
        assert_eq!(
            typed(page_failure(error, cursor)).await,
            (status, code.to_owned())
        );
    }
}
#[test]
fn sharing_catalogue_http_rejects_unknown_duplicate_and_oversized_queries() {
    for raw in [
        "offset=1",
        "limit=201",
        "limit=0",
        "q=%",
        "q=%FF",
        "q=%C3%28",
        "limit=1&limit=2",
        "cursor=x&cursor=y",
        "q=x&q=y",
    ] {
        assert!(query(Some(raw)).is_err(), "{raw}");
    }
    assert!(query(Some(&format!("q={}", "a".repeat(513)))).is_err());
    assert!(query(Some(&format!("cursor={}", "a".repeat(4097)))).is_err());
    assert!(query(Some("q=film&limit=60")).is_ok());
    // Browse v2 and the receiver's own watch filter are closed vocabularies.
    for raw in [
        "browse=1",
        "browse=3",
        "sort=rating",
        "show=recent",
        "sort=year&sort=title",
        "show=all&show=watched",
    ] {
        assert!(query(Some(raw)).is_err(), "{raw}");
    }
    for raw in [
        "browse=2&sort=year",
        "sort=added",
        "show=unwatched",
        "show=inprogress&q=a",
    ] {
        assert!(query(Some(raw)).is_ok(), "{raw}");
    }
}
#[tokio::test]
async fn sharing_catalogue_detail_presentation_is_opt_in_and_uses_cached_public_fields() {
    use plurx_core::sharing_catalogue_details::CatalogueRevisionKey;
    let _serial = BODY_FIXTURES.lock().await;
    let fixture = body_fixture().await;
    let identity = fixture
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("identity");
    let envelope =
        CatalogueRevisionKey::generate_sealed(&fixture.state.sharing.key, identity.clone())
            .expect("purpose key");
    let writer = rusqlite::Connection::open(&fixture.path).expect("fixture writer");
    writer
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA)
        .expect("purpose schema");
    writer
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                identity.server_id.to_string(),
                identity.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("stored purpose key");
    writer.execute("UPDATE items SET runtime_ms=7200000,air_date='2024-06-10',tmdb_id=9007199254740993,imdb_id='tt1234567' WHERE id=?1",[fixture.item]).expect("cached metadata");
    writer.execute("INSERT INTO library_annotations_ratings(item_id,source,value,scale,votes) VALUES(?1,'imdb',8.2,10,1200)",[fixture.item]).expect("cached rating");
    drop(writer);
    let router = sharing::peer_router(fixture.state.clone());
    for suffix in ["", "?presentation=1", "?presentation=2"] {
        let response = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/sharing/v1/items/{}{suffix}", fixture.item))
                    .header(
                        "authorization",
                        format!("CinemaShare {}", fixture.secret.expose()),
                    )
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        if suffix == "?presentation=2" {
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            continue;
        }
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("authorized body")
            .to_bytes();
        let value: Value = serde_json::from_slice(&bytes).expect("detail JSON");
        if suffix.is_empty() {
            assert!(
                value.get("presentation").is_none(),
                "old receivers keep the closed legacy shape"
            );
        } else {
            assert_eq!(value["presentation"]["runtime_ms"], 7200000);
            assert_eq!(value["presentation"]["air_date"], "2024-06-10");
            assert_eq!(value["presentation"]["tmdb_id"], "9007199254740993");
            assert_eq!(value["presentation"]["imdb_id"], "tt1234567");
            assert_eq!(value["presentation"]["ratings"][0]["value"], 8.2);
            assert_eq!(value["presentation"]["ratings"][0]["votes"], 1200);
        }
        assert!(!String::from_utf8_lossy(&bytes).contains("/private/"));
    }
}

enum PolicyVideo {
    Sdr,
    Hdr10,
    UnknownRate,
}

async fn source_policy_fixture(
    height: i64,
    video: PolicyVideo,
    tracks: Value,
) -> (
    BodyFixture,
    super::super::hls::SourcePlaybackTarget,
    HeaderMap,
) {
    use super::super::hls::SourcePlaybackTarget;
    use plurx_core::{
        sharing_catalogue_details::CatalogueRevisionKey,
        store::sharing_catalogue_details::SourceDetailsRead,
    };
    let fixture = body_fixture().await;
    let identity = fixture
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("identity");
    let envelope =
        CatalogueRevisionKey::generate_sealed(&fixture.state.sharing.key, identity.clone())
            .expect("fixture key");
    let key = CatalogueRevisionKey::open(&fixture.state.sharing.key, identity.clone(), &envelope)
        .expect("open");
    let source = fixture._directory.path().join("prepared.mp4");
    std::fs::write(&source, b"actual source presence").expect("actual file");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    writer
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA)
        .expect("fixture purpose schema");
    writer
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                identity.server_id.to_string(),
                identity.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("fixture purpose key");
    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate) VALUES(0,?1,?2,20,1000,60000,'mp4','h264',1920,1080,8,1000000)",rusqlite::params![fixture.item,source.to_str().expect("path")]).expect("actual Source file");
    writer
        .execute(
            "UPDATE files SET width=?1,height=?2,audio_streams=?3 WHERE id=0",
            rusqlite::params![height * 16 / 9, height, tracks.to_string()],
        )
        .expect("Source tracks");
    match video {
        PolicyVideo::Sdr => {}
        PolicyVideo::Hdr10 => {
            writer
                .execute(
                    "UPDATE files SET video_codec='hevc',bit_depth=10,hdr='hdr10' WHERE id=0",
                    [],
                )
                .expect("HDR title");
        }
        PolicyVideo::UnknownRate => {
            // No measured bitrate or duration for the size-based fallback.
            writer
                .execute(
                    "UPDATE files SET bitrate=NULL,duration_ms=NULL WHERE id=0",
                    [],
                )
                .expect("unknown bitrate");
        }
    }
    let hash = secret_hash(SecretDomain::Grant, &fixture.secret);
    let SourceDetailsRead::Authorized(witness) = fixture
        .state
        .store
        .source_item_file_witness(
            &hash,
            fixture.grant,
            SourceId::parse(&fixture.item.to_string()).expect("valid Source fixture value"),
            SourceId::parse("0").expect("valid Source fixture value"),
        )
        .await
        .expect("witness")
    else {
        panic!("authorized witness")
    };
    let target = SourcePlaybackTarget {
        server_id: identity.server_id,
        catalogue_epoch: identity.catalogue_epoch,
        library_id: SourceId::parse(&fixture.library.to_string())
            .expect("valid Source fixture value"),
        item_id: SourceId::parse(&fixture.item.to_string()).expect("valid Source fixture value"),
        file_id: SourceId::parse("0").expect("valid Source fixture value"),
        revision: key.file_revision(&witness).expect("revision"),
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("CinemaShare {}", fixture.secret.expose())
            .parse()
            .expect("valid Source fixture value"),
    );
    headers.insert(
        "cinemashare-viewer",
        "a".repeat(64).parse().expect("valid Source fixture value"),
    );
    (fixture, target, headers)
}

async fn check_source_auto(
    limits: Value,
    tracks: Value,
    expected_audio: Option<(Option<i64>, u32)>,
) {
    use super::super::{
        hls::prepare_source_playback,
        shared_playback::{source_decision, SourceDecisionRequest},
    };
    let _serial = BODY_FIXTURES.lock().await;
    let (fixture, target, headers) = source_policy_fixture(2160, PolicyVideo::Sdr, tracks).await;
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    writer
        .execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('sharing.limits.source_default',?1)",
            [limits.to_string()],
        )
        .expect("policy");
    let caps:plurx_core::playback::DeviceCaps=serde_json::from_value(json!({
        "v":2, "video":[{"codec":"h264","max_height":720,"present":["sdr"]}],
        "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":6,"passthrough":false,"sample_rates_hz":[48000]}],
        "containers":["mp4"],"transports":["hls","progressive"]
    })).expect("caps");
    let input = SourceDecisionRequest {
        reference: target.clone(),
        caps: caps.clone(),
        audio: None,
        subtitle: None,
        audio_offset_ms: None,
        force: None,
    };
    let response = source_decision(&fixture.state, &headers, input)
        .await
        .expect("preview");
    let preview: Value = serde_json::from_slice(
        &to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body"),
    )
    .expect("decision");
    let body=serde_json::from_value(json!({"playback_id":"auto","request_id":"auto-1","presentation":"vod","quality_auto":true,"caps":caps})).expect("auto body");
    let start = prepare_source_playback(&fixture.state, &headers, target, body)
        .await
        .expect("Auto Start");
    let request = start.request();
    assert!(
        matches!(
            request.kind,
            crate::transcode::SessionKind::Transcode { height: 720 }
        ),
        "request {:?}",
        request.kind
    );
    assert_eq!(start.resolved_height(), 720);
    let ladder = preview["decision"]["ladder"].as_array().expect("ladder");
    assert_eq!(ladder[0]["height"], 720);
    assert!(ladder
        .iter()
        .all(|row| row["height"].as_i64().unwrap() <= 720));
    let rung = start.decision().shared_rung.expect("planned rung");
    assert_eq!(rung.height, 720);
    assert_eq!(ladder[0]["peak_kbps"], rung.peak_kbps);
    let emitted = start.start_ladder(2160);
    assert_eq!(emitted.first(), Some(&rung));
    assert_eq!(json!(emitted), preview["decision"]["ladder"]);
    assert!(start.start_ladder(480).iter().all(|row| row.height <= 480));
    assert!(crate::media_sessions::source_session_request_is_valid(
        request,
        start.principal()
    ));
    if let Some((index, audio)) = expected_audio {
        let options = fixture
            .state
            .transcode
            .source_encode_options_for_test(request, start.file(), rung)
            .expect("producer recipe");
        assert_eq!(options.audio_index, index);
        let delivery = options
            .audio
            .as_ref()
            .expect("frozen audio choice including silence");
        assert_eq!(delivery.budget_kbps(), audio);
        assert_eq!(request.audio_delivery.as_ref(), Some(delivery));
        assert_eq!(options.video_bitrate_kbps * 3 / 2 + audio, rung.peak_kbps);
        assert_eq!(rung.peak_kbps, limits["max_bitrate_kbps"]);
    }
}

#[tokio::test]
async fn sharing_limits_over_limit_original_retains_link_for_auto_only() {
    check_link_under_policy(PolicyVideo::Sdr, json!({"max_height":720})).await;
}

#[tokio::test]
async fn sharing_limits_unknown_rate_keeps_auto_link_and_manual_height() {
    check_link_under_policy(
        PolicyVideo::UnknownRate,
        json!({
            "max_height":720, "max_bitrate_kbps":20000, "when_over_limit":"convert"
        }),
    )
    .await;
}

async fn check_link_under_policy(video: PolicyVideo, limits: Value) {
    use super::super::{
        hls::{prepare_source_playback, CreateSession},
        shared_playback::{source_decision, SourceDecisionRequest},
    };
    use crate::sharing::decision_wire::LinkRate;
    let _serial = BODY_FIXTURES.lock().await;
    let (fixture, target, mut headers) = source_policy_fixture(1080, video, json!([])).await;
    let writer = rusqlite::Connection::open(&fixture.path).unwrap();
    writer
        .execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('sharing.limits.source_default',?1)",
            [limits.to_string()],
        )
        .unwrap();
    let caps = json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]});
    let link = Some(LinkRate {
        down_kbps: 5000,
        age_ms: 100,
    });
    headers.insert("x-plurx-receiver-link", "v1".parse().unwrap());
    // Decision carries only the quality force. Compare it to actual
    // legacy and explicit Start bodies, including omitted JSON fields.
    for (force, starts) in [
        (
            None,
            vec![
                json!({}),
                json!({"overrides":null}),
                json!({"overrides":{}}),
                json!({"overrides":{"force":null}}),
                json!({"quality_auto":true}),
                json!({"quality_auto":true,"height":720,"copy":false}),
            ],
        ),
        (
            Some("auto"),
            vec![
                json!({"overrides":{"force":"auto"}}),
                json!({"overrides":{"force":"auto"},"copy":true}),
                json!({"overrides":{"force":"auto"},"copy":false}),
                json!({"overrides":{"force":"auto"},"quality_auto":true}),
            ],
        ),
        (
            Some("original"),
            vec![
                json!({"overrides":{"force":"original"},"copy":true}),
                json!({"overrides":{"force":"original"},"copy":true,"quality_auto":false}),
            ],
        ),
        (
            Some("transcode"),
            vec![
                json!({"overrides":{"force":"transcode"}}),
                json!({"overrides":{"force":"transcode"},"height":720,"copy":false}),
                json!({"overrides":{"force":"transcode"},"height":720,"copy":false,"quality_auto":false}),
                // Old clients can express a manual pick with just a height.
                json!({"height":720}),
                json!({"height":720,"overrides":{}}),
                json!({"height":720,"overrides":{"force":"auto"}}),
                json!({"height":720,"quality_auto":false}),
                json!({"quality_auto":false,"overrides":{"force":"auto"}}),
            ],
        ),
    ] {
        let manual = force == Some("transcode");
        let input = SourceDecisionRequest {
            reference: target.clone(),
            caps: serde_json::from_value(caps.clone()).unwrap(),
            link,
            audio: None,
            subtitle: None,
            audio_offset_ms: None,
            force: force.map(str::to_owned),
        };
        let response = source_decision(&fixture.state, &headers, input)
            .await
            .unwrap();
        let preview: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        let top = &preview["decision"]["ladder"][0];
        assert_eq!(
            preview["decision"]["fit"]["link_bound"], !manual,
            "force={force:?}"
        );
        for fields in starts {
            let mut wire = json!({
                "playback_id":"bounded-original","request_id":uuid::Uuid::new_v4(),
                "presentation":"vod","caps":caps
            });
            wire.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let mut session: CreateSession = serde_json::from_value(wire).unwrap();
            session.shared_link = link;
            let start = prepare_source_playback(&fixture.state, &headers, target.clone(), session)
                .await
                .unwrap();
            let (height, peak) = if manual { (720, 6000) } else { (480, 3000) };
            assert_eq!(
                start.resolved_height(),
                height,
                "force={force:?}, Start={fields}"
            );
            assert!(matches!(
                start.request().kind,
                crate::transcode::SessionKind::Transcode { .. }
            ));
            let rung = start.decision().shared_rung.expect("required encode");
            assert_eq!(rung.peak_kbps, peak, "force={force:?}, Start={fields}");
            assert_eq!(
                top["height"],
                start.resolved_height(),
                "force={force:?}, Start={fields}"
            );
            assert_eq!(
                top["peak_kbps"], rung.peak_kbps,
                "force={force:?}, Start={fields}"
            );
            assert_eq!(start.start_ladder(1080)[0], rung);
        }
    }
}

#[tokio::test]
async fn sharing_limits_manual_encode_respects_explicit_sdr() {
    use super::super::hls::{prepare_source_playback, CreateSession};
    use plurx_core::transcode::{EncoderCaps, Pipeline};
    use std::sync::Arc;
    let _serial = BODY_FIXTURES.lock().await;
    let (fixture, target, headers) =
        source_policy_fixture(2160, PolicyVideo::Hdr10, json!([])).await;
    let writer = rusqlite::Connection::open(&fixture.path).unwrap();
    writer
        .execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('sharing.limits.source_default',?1)",
            [json!({"max_height":1080,"allow_hdr":true}).to_string()],
        )
        .unwrap();
    let mut state = fixture.state.clone();
    state.replace_transcode_for_test(Arc::new(
        crate::transcode::TranscodeManager::new(
            Arc::clone(&state.store),
            fixture._directory.path().join("qsv"),
            EncoderCaps {
                qsv: true,
                ..Default::default()
            },
            Pipeline::Cpu,
        )
        .with_hdr10_passthrough(true)
        .with_hdr10_passthrough_qsv(true),
    ));
    Arc::make_mut(&mut state.system).hdr10_passthrough = true;
    let caps = json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]},
        {"codec":"hevc","profiles":["main10"],"max_height":2160,"present":["sdr","pq"]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]});
    for (auto, hdr) in [(false, true), (true, false), (false, false)] {
        let session: CreateSession = serde_json::from_value(json!({
            "playback_id":"bounded-grade","request_id":uuid::Uuid::new_v4(),"caps":caps,
            "quality_auto":auto,"copy":false,"presentation":"vod","height":1080,
            "hdr10":hdr,"overrides":{"force":"transcode"}
        }))
        .unwrap();
        let start = prepare_source_playback(&state, &headers, target.clone(), session)
            .await
            .unwrap();
        assert_eq!(start.resolved_height(), 1080);
        assert_eq!(
            start.request().hdr10,
            hdr,
            "auto={auto}, requested HDR={hdr}"
        );
        assert_eq!(
            start.decision().decision.delivered_dynamic_range,
            if hdr { "hdr10" } else { "sdr" }
        );
    }
}

#[tokio::test]
async fn sharing_limits_auto_height_respects_the_decoder_without_link_or_peak() {
    check_source_auto(json!({"max_height":1080}), json!([]), None).await;
}

#[tokio::test]
async fn sharing_limits_auto_silent_encode_fits_at_the_video_peak() {
    check_source_auto(json!({"max_bitrate_kbps":6000}), json!([]), Some((None, 0))).await;
}

#[tokio::test]
async fn sharing_limits_auto_uses_policy_audio_for_preview_and_encoder() {
    let tracks = json!([
        {"index":0,"codec":"aac","channels":6,"default":false,"channel_layout":"5.1"},
        {"index":1,"codec":"aac","channels":2,"default":true,"channel_layout":"stereo"}
    ]);
    check_source_auto(
        json!({"max_bitrate_kbps":6160}),
        tracks,
        Some((Some(1), 160)),
    )
    .await;
}

#[tokio::test]
async fn sharing_source_preparation_uses_complete_live_file_and_real_principal_engine() {
    use super::super::{
        hls::{prepare_source_playback, CreateSession, SourcePlaybackTarget},
        stream,
    };
    let _serial = BODY_FIXTURES.lock().await;
    let (fixture, target, headers) = source_policy_fixture(1080, PolicyVideo::Sdr, json!([])).await;
    let source = fixture._directory.path().join("prepared.mp4");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    let caps:plurx_core::playback::DeviceCaps=serde_json::from_value(json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]})).expect("caps");
    let body = || {
        serde_json::from_value::<CreateSession>(json!({"playback_id":"shared-player","request_id":"shared-request","copy":true,"height":1080,"quality_auto":false,"presentation":"vod","caps":caps})).expect("body")
    };
    let prepared = prepare_source_playback(&fixture.state, &headers, target.clone(), body())
        .await
        .expect("actual Source preparation");
    // Response projection is pure presentation evidence; this StartInfo
    // fixture does not assert physical admission or publication.
    let session = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let info = crate::transcode::StartInfo::source_vod_response_for_test(
        &session,
        60_000,
        1080,
        prepared.request().kind,
        prepared.request().audio_delivery.clone(),
    );
    // The presentation (and with it the media origin) is minted only by the
    // exact bound durable invocation, never by preparation alone. This
    // single-store fixture has no Source session schema or cluster member
    // floor to claim with; the bound projection is proven over the real
    // Source fixture by shared_source_playback::tests::
    // sharing_source_bound_invocation_projects_the_complete_start_response.
    assert!(
        prepared
            .start_response(&fixture.state, &info, &incarnation, 7)
            .await
            .is_err(),
        "an unbound preparation has no presentation to describe"
    );
    let decision_input = || super::super::shared_playback::SourceDecisionRequest {
        reference: target.clone(),
        caps: caps.clone(),
        audio: None,
        subtitle: None,
        audio_offset_ms: None,
        force: None,
    };
    let peer_response =
        super::super::shared_playback::source_decision(&fixture.state, &headers, decision_input())
            .await
            .expect("current peer decision");
    let peer_payload: Value = serde_json::from_slice(
        &to_bytes(peer_response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("bounded body"),
    )
    .expect("peer payload");
    assert_eq!(peer_payload["protocol"], 1);
    assert_eq!(
        peer_payload["reference"],
        serde_json::to_value(&target).expect("reference")
    );
    // The closed peer wire carries the complete engine decision except the
    // sent-stream description, which the receiver writes under its own file
    // identity (`source_decision_payload`, `project_decoded_decision`).
    let mut expected_decision =
        serde_json::to_value(prepared.decision_for_test()).expect("complete engine");
    assert!(
        expected_decision
            .as_object_mut()
            .expect("decision object")
            .remove("sent_stream")
            .is_some(),
        "Source's own direct-play decision describes the sent stream"
    );
    assert_eq!(peer_payload["decision"], expected_decision);
    assert!(
        peer_payload.get("limits").is_none(),
        "legacy peer stays closed"
    );
    // The title decision and a hostile Original copy/quality successor
    // must reduce the same way, without invalidating the original witness.
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../../../tests/sharing/limits-fixtures.json"
    ))
    .expect("limits fixtures");
    let mut policy = fixtures["exports"]["dana"]["effective"].clone();
    policy["max_height"] = json!(720);
    let set_limits = |limits: &Value| {
        writer.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('sharing.limits.source_default',?1)", [limits.to_string()]).expect("policy");
    };
    set_limits(&policy);
    let mut affirmed = headers.clone();
    affirmed.insert("x-plurx-receiver-limits", "v1".parse().expect("affirm"));
    let mut input = decision_input();
    input.force = Some("original".into());
    let response = super::super::shared_playback::source_decision(&fixture.state, &affirmed, input)
        .await
        .expect("preview");
    let preview: Value = serde_json::from_slice(
        &to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body"),
    )
    .expect("JSON");
    assert_eq!(preview["limits"]["reduced"], json!(["resolution"]));
    assert_eq!(preview["limits"]["bound_by"]["max_height"], "source");
    let original = || {
        let mut b = body();
        b.overrides = Some(serde_json::from_value(json!({"force":"original"})).expect("force"));
        b.processed_upgrade = Some(false);
        b
    };
    let limited = prepare_source_playback(&fixture.state, &headers, target.clone(), original())
        .await
        .expect("clamp unaffirmed copy");
    assert!(!limited.processed_upgrade_offered);
    assert!(matches!(
        limited.request().kind,
        crate::transcode::SessionKind::Transcode { height: 720 }
    ));
    assert_eq!(
        preview["decision"]["method"],
        json!(limited.decision().decision.method)
    );
    assert_eq!(
        preview["decision"]["ladder"][0]["height"],
        limited.resolved_height()
    );
    assert_eq!(
        preview["decision"]["ladder"][0]["peak_kbps"],
        limited.decision().shared_rung.expect("peak").peak_kbps
    );
    // The selected audio may change between preview and execution. For
    // the same video target, account for the final layout exactly once.
    {
        use plurx_core::playback::audio::{AudioAction, AudioDelivery};
        use plurx_core::sharing_limits::SharedPlaybackLimits;
        let height = limited.resolved_height();
        let rung = crate::transcode::shared_encode_rung_with_audio(height, 20_000, 192)
            .expect("AAC stereo preview");
        let policy_for = |peak| {
            super::super::shared_source_limits::SourcePolicy::plan(
                &fixture.state,
                SharedPlaybackLimits {
                    max_bitrate_kbps: Some(peak),
                    ..Default::default()
                },
                limited.file(),
            )
            .expect("convert")
        };
        let mut request = limited.request().clone();
        let audio = |action| {
            Some(AudioDelivery {
                action,
                downmix: None,
                reason: "final track".into(),
                source_index: None,
            })
        };
        request.audio_delivery = audio(AudioAction::Encode {
            codec: "aac".into(),
            channels: 2,
            layout: None,
            bitrate_kbps: 192,
            sample_rate: 48_000,
        });
        let check = |cap, request: &crate::transcode::SessionRequest| {
            policy_for(cap).check_request(limited.file(), request, Some(rung))
        };
        check(rung.peak_kbps, &request).expect("preview fits exactly");
        request.audio_delivery = audio(AudioAction::Copy {
            codec: "ac3".into(),
            channels: 6,
        });
        let final_peak = rung.peak_kbps - 192 + 640;
        assert!(matches!(
            check(final_peak - 1, &request),
            Err(ApiError::Typed {
                code: "sharing_limits_unsatisfiable",
                ..
            })
        ));
        check(final_peak, &request).expect("video plus copied audio fits exactly");
    }
    let mut upgrade = original();
    upgrade.processed_upgrade = Some(true);
    assert!(matches!(
        prepare_source_playback(&fixture.state, &headers, target.clone(), upgrade).await,
        Err(ApiError::Typed {
            code: "sharing_limits_unsatisfiable",
            ..
        })
    ));
    policy["when_over_limit"] = json!("dont_offer");
    set_limits(&policy);
    assert!(matches!(
        prepare_source_playback(&fixture.state, &headers, target.clone(), original()).await,
        Err(ApiError::Typed {
            code: "sharing_limits_not_offered",
            ..
        })
    ));
    set_limits(&json!({}));
    let mut wrong = decision_input();
    wrong.reference.server_id = uuid::Uuid::new_v4();
    assert!(
        super::super::shared_playback::source_decision(&fixture.state, &headers, wrong)
            .await
            .is_err()
    );
    let mut empty = decision_input();
    empty.caps = plurx_core::playback::DeviceCaps::default();
    assert!(
        super::super::shared_playback::source_decision(&fixture.state, &headers, empty)
            .await
            .is_err()
    );
    assert_eq!(prepared.file().id, 0);
    assert!(crate::media_sessions::source_session_request_is_valid(
        prepared.request(),
        prepared.principal()
    ));
    assert!(!crate::media_sessions::worker_session_request_is_valid(
        prepared.request()
    ));
    let mut negative = prepared.request().clone();
    negative.file_id = -1;
    assert!(!crate::media_sessions::source_session_request_is_valid(
        &negative,
        prepared.principal()
    ));
    assert!(!crate::media_sessions::source_session_request_is_valid(
        prepared.request(),
        &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
    ));
    assert_eq!(prepared.file().path, source);
    assert_eq!(prepared.principal().local_user_id(), None);
    assert_eq!(prepared.decision_for_test().prior_kbps, None);
    assert_eq!(
        prepared.request().request_id.as_deref(),
        Some("shared-request")
    );
    assert!(matches!(
        prepared.request().kind,
        crate::transcode::SessionKind::Copy { .. }
    ));
    assert_ne!(
        prepared.fingerprint(),
        prepared.request().durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        )
    );
    let mut other_headers = headers.clone();
    other_headers.insert(
        "cinemashare-viewer",
        "b".repeat(64).parse().expect("valid Source fixture value"),
    );
    let other = prepare_source_playback(&fixture.state, &other_headers, target.clone(), body())
        .await
        .expect("distinct Source viewer");
    assert_ne!(
        prepared.fingerprint(),
        other.fingerprint(),
        "equal numeric Source files and request IDs do not collapse distinct sharing viewers"
    );
    let prior = plurx_core::domain::NetworkPrior {
        sustained_kbps: Some(1),
        ..Default::default()
    };
    assert!(
        super::super::hls::resolve_plan_for_principal(
            super::super::hls::FilePlanInputs {
                snapshot: None,
                state: &fixture.state,
                file_id: 0,
                source: Some(prepared.file()),
                network_prior: Some(&prior)
            },
            prepared.principal(),
            None,
            body()
        )
        .await
        .is_err(),
        "Source planner refuses Local network-prior injection"
    );
    let user = fixture
        .state
        .store
        .create_user("local-engine-fixture", "synthetic-hash", false)
        .await
        .expect("real local account");
    let Json(local) = stream::decision(
        super::super::extract::AuthUser(user),
        State(fixture.state.clone()),
        axum::extract::Path(0),
        axum::extract::Query(stream::Caps {
            caps_v2: Some(caps.clone()),
            ..Default::default()
        }),
        HeaderMap::new(),
        super::super::network::RemoteAddress(None),
    )
    .await
    .expect("actual Local decision");
    assert_eq!(serde_json::to_value(prepared.decision_for_test()).expect("valid Source fixture value"),serde_json::to_value(local).expect("valid Source fixture value"),"full actual engine decision parity, including source facts, tracks, delivery, quality candidates and ladder");
    for changed in [
        SourcePlaybackTarget {
            server_id: uuid::Uuid::new_v4(),
            ..target.clone()
        },
        SourcePlaybackTarget {
            catalogue_epoch: uuid::Uuid::new_v4(),
            ..target.clone()
        },
        SourcePlaybackTarget {
            library_id: SourceId::parse(&fixture.private.to_string())
                .expect("valid Source fixture value"),
            ..target.clone()
        },
        SourcePlaybackTarget {
            revision: plurx_core::sharing_catalogue_details::FileRevision::parse(&"0".repeat(64))
                .expect("valid Source fixture value"),
            ..target.clone()
        },
    ] {
        assert!(
            prepare_source_playback(&fixture.state, &headers, changed, body())
                .await
                .is_err()
        );
    }
    writer
        .execute(
            "UPDATE files SET mtime=2000 WHERE id=?1",
            [prepared.file().id],
        )
        .expect("real file revision changed");
    assert!(
        prepare_source_playback(&fixture.state, &headers, target.clone(), body())
            .await
            .is_err()
    );
    writer
        .execute(
            "UPDATE files SET mtime=1000 WHERE id=?1",
            [prepared.file().id],
        )
        .expect("restore snapshot");
    writer
        .execute(
            "UPDATE items SET library_id=?1 WHERE id=?2",
            rusqlite::params![fixture.private, fixture.item],
        )
        .expect("move outside grant");
    assert!(
        prepare_source_playback(&fixture.state, &headers, target, body())
            .await
            .is_err()
    );
    let sessions: i64 = writer
        .query_row("SELECT count(*) FROM media_sessions", [], |row| row.get(0))
        .expect("actual session rows");
    assert_eq!(
        sessions, 0,
        "preparation allocates no physical or durable Source session"
    );
}

#[tokio::test]
async fn shared_auto_preserves_unindexed_hdr10_hevc_before_source_start() {
    use plurx_core::playback::PlaybackMethod;
    let _serial = BODY_FIXTURES.lock().await;
    let fixture = body_fixture().await;
    let source = fixture._directory.path().join("unindexed.mkv");
    std::fs::write(&source, b"planning fixture source presence").expect("source");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate,hdr,audio_streams) VALUES(0,?1,?2,20,1000,60000,'mkv','hevc',3840,2160,10,1000000,'hdr10','[{\"index\":0,\"codec\":\"eac3\",\"channels\":6,\"default\":true}]')",rusqlite::params![fixture.item,source.to_str().expect("path")]).expect("Source file");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(json!({
        "v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]},{"codec":"hevc","max_height":2160,"present":["sdr","pq"]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"progressive_hevc_sample_entries":["hvc1"]
    })).expect("caps");
    let query = |force: &str| super::super::stream::Caps {
        caps_v2: Some(caps.clone()),
        force: Some(force.to_owned()),
        audio_offset_ms: Some(250),
        ..Default::default()
    };
    let file = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("file read")
        .expect("file");
    let original = super::super::stream::decision_for_source_file(
        &fixture.state,
        file.clone(),
        query("original"),
    )
    .await
    .expect("Original decision");
    assert_eq!(original.decision.method, PlaybackMethod::Remux);
    assert!(!original.vod_indexed);
    let auto =
        super::super::stream::decision_for_source_file(&fixture.state, file.clone(), query("auto"))
            .await
            .expect("Auto decision");
    let encoded =
        super::super::stream::decision_for_source_file(&fixture.state, file, query("transcode"))
            .await
            .expect("encoded decision");
    assert_eq!(auto.decision.method, PlaybackMethod::Remux);
    assert!(
        auto.decision.transcode_audio,
        "EAC3 must convert without encoding video"
    );
    assert_eq!(auto.decision.delivered_dynamic_range, "hdr10");
    assert!(
        !auto.vod_indexed,
        "a Source Start copies without a whole-film index"
    );
    assert!(matches!(
        auto.delivery,
        super::super::stream::DeliveryPlan::Remux { .. }
    ));
    assert_eq!(encoded.decision.method, PlaybackMethod::Transcode);
    assert_eq!(
        encoded.decision.delivered_dynamic_range, "sdr",
        "fixture has no HDR encoder: copy must not depend on one"
    );
    let mut hevc_only = query("auto");
    hevc_only
        .caps_v2
        .as_mut()
        .expect("caps")
        .video
        .retain(|video| video.codec == "hevc");
    let file = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("read")
        .expect("file");
    let copy = super::super::stream::decision_for_source_file(&fixture.state, file, hevc_only)
        .await
        .expect("HEVC-only HDR10 client");
    assert_eq!(copy.decision.method, PlaybackMethod::Remux);
    assert_eq!(copy.decision.delivered_dynamic_range, "hdr10");
    let mut sdr_only = query("auto");
    for video in &mut sdr_only.caps_v2.as_mut().expect("caps").video {
        video
            .present
            .retain(|transfer| *transfer == plurx_core::playback::Transfer::Sdr);
    }
    let file = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("read")
        .expect("file");
    let sdr = super::super::stream::decision_for_source_file(&fixture.state, file, sdr_only)
        .await
        .expect("SDR-only client");
    assert_eq!(sdr.decision.method, PlaybackMethod::Transcode);
    assert_eq!(sdr.decision.delivered_dynamic_range, "sdr");
    // The real Source preparation must freeze the same copy request the
    // client builds from that decision, before any physical producer admission.
    use plurx_core::sharing_catalogue_details::CatalogueRevisionKey;
    use plurx_core::store::sharing_catalogue_details::SourceDetailsRead;
    let identity = fixture
        .state
        .store
        .sharing_identity(1000)
        .await
        .expect("identity");
    let envelope =
        CatalogueRevisionKey::generate_sealed(&fixture.state.sharing.key, identity.clone())
            .expect("revision key");
    let key = CatalogueRevisionKey::open(&fixture.state.sharing.key, identity.clone(), &envelope)
        .expect("open key");
    writer
        .execute_batch(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA)
        .expect("revision schema");
    writer
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                identity.server_id.to_string(),
                identity.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("revision key row");
    let hash = secret_hash(SecretDomain::Grant, &fixture.secret);
    let SourceDetailsRead::Authorized(witness) = fixture
        .state
        .store
        .source_item_file_witness(
            &hash,
            fixture.grant,
            SourceId::parse(&fixture.item.to_string()).expect("item"),
            SourceId::parse("0").expect("file"),
        )
        .await
        .expect("witness")
    else {
        panic!("authorized source")
    };
    let target = super::super::hls::SourcePlaybackTarget {
        server_id: identity.server_id,
        catalogue_epoch: identity.catalogue_epoch,
        library_id: SourceId::parse(&fixture.library.to_string()).expect("library"),
        item_id: SourceId::parse(&fixture.item.to_string()).expect("item"),
        file_id: SourceId::parse("0").expect("file"),
        revision: key.file_revision(&witness).expect("revision"),
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("CinemaShare {}", fixture.secret.expose())
            .parse()
            .expect("fixture credential"),
    );
    headers.insert(
        "cinemashare-viewer",
        "a".repeat(64).parse().expect("viewer"),
    );
    let body:super::super::hls::CreateSession=serde_json::from_value(json!({"playback_id":"shared-auto-regression","request_id":uuid::Uuid::new_v4(),"copy":true,"aac":true,"presentation":"vod","caps":caps})).expect("copy request");
    let prepared =
        super::super::hls::prepare_source_playback(&fixture.state, &headers, target, body)
            .await
            .expect("Source HDR10 copy preparation");
    assert_eq!(
        prepared.decision_for_test().decision.method,
        PlaybackMethod::Remux
    );
    assert_eq!(
        prepared
            .decision_for_test()
            .decision
            .delivered_dynamic_range,
        "hdr10"
    );
    assert!(matches!(
        prepared.request().kind,
        crate::transcode::SessionKind::Copy { .. }
    ));
    // A cold H.264 Source can build its index; it still uses copy admission.
    writer
        .execute("UPDATE files SET video_codec='h264',hdr=NULL,bit_depth=8,width=1920,height=1080 WHERE id=0", [])
        .expect("H264 source");
    let h264 = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("read")
        .expect("file");
    let cold = super::super::stream::decision_for_source_file(&fixture.state, h264, query("auto"))
        .await
        .expect("cold H264 decision");
    assert_eq!(cold.decision.method, PlaybackMethod::Remux);
}

/// A Dolby Vision title the node indexed for local playback is indexed for
/// a shared start too: the Source decision derives the copy identity from the
/// node's boot-measured `dovi_rpu`, the value local analysis built it from,
/// not a hard-coded `false` that names a different (never-built) pipeline.
#[tokio::test]
async fn shared_decision_reports_a_locally_indexed_dolby_vision_title_as_indexed() {
    use plurx_core::playback::PlaybackMethod;
    let _serial = BODY_FIXTURES.lock().await;
    let mut fixture = body_fixture().await;
    fixture.state.system = Arc::new(crate::state::SystemInfo {
        dovi_rpu: true,
        ..(*fixture.state.system).clone()
    });
    let source = fixture._directory.path().join("indexed-dv.mkv");
    std::fs::write(&source, b"planning fixture source presence").expect("source");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate,hdr,hdr_format,dv_profile,dv_level,dv_bl_compat_id,dv_el_present,dv_rpu_present,audio_streams) VALUES(0,?1,?2,20,1000,60000,'mkv','hevc',3840,2160,10,1000000,'dolby_vision','Dolby Vision · Profile 8.1 (HDR10-compatible)',8,6,1,0,1,'[{\"index\":0,\"codec\":\"aac\",\"channels\":2,\"default\":true}]')",rusqlite::params![fixture.item,source.to_str().expect("path")]).expect("Source file");
    // An HDR10 player with no Dolby Vision decoder: the planner strips to
    // the HDR10 base, the one copy whose identity depends on `dovi_rpu`.
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(json!({
        "v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]},{"codec":"hevc","max_height":2160,"present":["sdr","pq"]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"progressive_hevc_sample_entries":["hvc1"]
    })).expect("caps");
    let query = || super::super::stream::Caps {
        caps_v2: Some(caps.clone()),
        force: Some("original".to_owned()),
        ..Default::default()
    };
    let file = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("file read")
        .expect("file");
    let unindexed =
        super::super::stream::decision_for_source_file(&fixture.state, file.clone(), query())
            .await
            .expect("unindexed decision");
    assert_eq!(unindexed.decision.method, PlaybackMethod::Remux);
    assert!(!unindexed.decision.preserve_dolby_vision);
    assert!(!unindexed.decision.convert_dolby_vision);
    assert_eq!(unindexed.decision.delivered_dynamic_range, "hdr10");
    assert!(!unindexed.vod_indexed);
    // The strip identity local playback builds and serves
    // (`copy_video_pipeline` with the node's `dovi_rpu`).
    let local = crate::vodserve::copy_video_pipeline(&file, None, true, false, false);
    let index = plurx_core::segplan::FragmentIndex::new(
        16_000,
        vec![plurx_core::segplan::IndexRow {
            dts: 0,
            duration: 96_000,
            bytes: 100_000,
            video_bytes: 99_000,
            class: plurx_core::fmp4::CutClass::CleanIdr,
            first_cto: None,
        }],
        "sha",
        crate::fragindex::identity_for(&file, local),
    );
    fixture
        .state
        .store
        .put_fragment_index(0, &index)
        .await
        .expect("local Dolby Vision strip index");
    let indexed = super::super::stream::decision_for_source_file(&fixture.state, file, query())
        .await
        .expect("indexed decision");
    assert_eq!(indexed.decision.method, PlaybackMethod::Remux);
    assert!(
        indexed.vod_indexed,
        "the Source decision must find the index local playback built for this Dolby Vision copy"
    );
}

/// The shared decision a receiver shows is the Start it gets: without the
/// receiver's Dolby Vision affirmation a Profile 8.1 title is planned as its
/// HDR10 base, with it as Dolby Vision.
#[tokio::test]
async fn shared_decision_withholds_dolby_vision_from_an_unaffirmed_receiver() {
    use plurx_core::playback::PlaybackMethod;
    let _serial = BODY_FIXTURES.lock().await;
    let mut fixture = body_fixture().await;
    fixture.state.system = Arc::new(crate::state::SystemInfo {
        dovi_rpu: true,
        ..(*fixture.state.system).clone()
    });
    let source = fixture._directory.path().join("p81.mkv");
    std::fs::write(&source, b"planning fixture source presence").expect("source");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,video_profile,width,height,bit_depth,bitrate,hdr,hdr_format,dv_profile,dv_level,dv_bl_compat_id,dv_el_present,dv_rpu_present,audio_streams) VALUES(0,?1,?2,20,1000,60000,'mkv','hevc','Main 10',3840,2160,10,1000000,'dolby_vision','Dolby Vision · Profile 8.1 (HDR10-compatible)',8,6,1,0,1,'[{\"index\":0,\"codec\":\"aac\",\"channels\":2,\"default\":true}]')",rusqlite::params![fixture.item,source.to_str().expect("path")]).expect("Source file");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(json!({
        "v":2,"video":[{"codec":"hevc","profiles":["main10"],"max_height":2160,"present":["sdr","pq"],"dv_profiles":[8]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],"dv_transport":"hls"
    })).expect("caps");
    let file = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("file read")
        .expect("file");
    let mut affirming = axum::http::HeaderMap::new();
    affirming.insert(
        super::super::shared_source_playback::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
        super::super::shared_source_playback::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE
            .parse()
            .expect("header"),
    );
    let decide = |headers: axum::http::HeaderMap| {
        let caps = super::super::shared_playback::receiver_decision_caps(&headers, caps.clone());
        let state = fixture.state.clone();
        let file = file.clone();
        async move {
            super::super::stream::decision_for_source_file(
                &state,
                file,
                super::super::stream::Caps {
                    caps_v2: Some(caps),
                    ..Default::default()
                },
            )
            .await
            .expect("shared decision")
        }
    };
    let withheld = decide(axum::http::HeaderMap::new()).await;
    assert_eq!(withheld.decision.method, PlaybackMethod::Remux);
    assert!(!withheld.decision.preserve_dolby_vision);
    assert_eq!(withheld.decision.delivered_dynamic_range, "hdr10");
    let affirmed = decide(affirming).await;
    assert!(affirmed.decision.preserve_dolby_vision);
    assert_eq!(affirmed.decision.delivered_dynamic_range, "dolby_vision");
}

/// A Dolby Vision title found only in its own pictures (a verified packet
/// sample, no configuration record) is routed by its base layer for a
/// receiver exactly as for a Local viewer, even when the receiver affirms
/// Dolby Vision relay and the client lists the profile.
///
/// The receiver never routes a shared file: the Source plans every shared
/// decision and Start from its own planning snapshot, which projects the
/// in-band-only fact from the stored graft in both stores. So the fact needs
/// no place on the shared wire (`SourceDolbyVision` is label-only), and a
/// receiver, whatever its version, can only be handed what the Source planned.
#[tokio::test]
async fn shared_decision_routes_an_in_band_only_title_by_its_base_layer() {
    let _serial = BODY_FIXTURES.lock().await;
    let mut fixture = body_fixture().await;
    fixture.state.system = Arc::new(crate::state::SystemInfo {
        dovi_rpu: true,
        ..(*fixture.state.system).clone()
    });
    let source = fixture._directory.path().join("sampled-p8.mkv");
    std::fs::write(&source, b"planning fixture source presence").expect("source");
    let writer = rusqlite::Connection::open(&fixture.path).expect("writer");
    // What the scanner stores for a sampled Profile 8: the profile and RPU
    // from the sample, no level, compatibility id or enhancement-layer fact,
    // and the graft beside the FFprobe measurements.
    writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,video_profile,width,height,bit_depth,bitrate,hdr,hdr_format,dv_profile,dv_rpu_present,probe_json,audio_streams) VALUES(0,?1,?2,20,1000,60000,'mkv','hevc','Main 10',3840,2160,10,1000000,'dolby_vision','Dolby Vision · Profile 8 (HDR10-compatible)',8,1,?3,'[{\"index\":0,\"codec\":\"aac\",\"channels\":2,\"default\":true}]')",rusqlite::params![fixture.item,source.to_str().expect("path"),r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"hevc","color_transfer":"smpte2084"}],"plurx_dv_packet_sample_v1":{"origin":"source_packet_sample","stream_index":0,"sampled_profile":8,"packets":16,"base_transfer":"smpte2084"}}"#]).expect("Source file");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(json!({
        "v":2,"video":[{"codec":"hevc","profiles":["main10"],"max_height":2160,"present":["sdr","pq"],"dv_profiles":[8]}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],"dv_transport":"hls"
    })).expect("caps");
    // The exact read `source_decision` plans a shared file from.
    let shared = fixture
        .state
        .store
        .playback_planning_snapshot(0, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning snapshot read")
        .expect("planning snapshot")
        .file;
    assert!(shared.dolby_vision.in_band_only);
    assert!(plurx_core::playback::dolby_vision_in_band_only(&shared));
    let local = fixture
        .state
        .store
        .get_file(0)
        .await
        .expect("file read")
        .expect("file");
    assert!(local.dolby_vision.in_band_only);
    let mut affirming = axum::http::HeaderMap::new();
    affirming.insert(
        super::super::shared_source_playback::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
        super::super::shared_source_playback::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE
            .parse()
            .expect("header"),
    );
    let decide = |file: plurx_core::domain::MediaFile, caps: plurx_core::playback::DeviceCaps| {
        let state = fixture.state.clone();
        async move {
            super::super::stream::decision_for_source_file(
                &state,
                file,
                super::super::stream::Caps {
                    caps_v2: Some(caps),
                    ..Default::default()
                },
            )
            .await
            .expect("decision")
        }
    };
    let local_decision = decide(local, caps.clone()).await;
    // The same title with a record to hand over is preserved for this
    // receiver, so what follows turns on the in-band-only fact alone.
    let mut recorded = shared.clone();
    recorded.dolby_vision.in_band_only = false;
    let recorded = decide(
        recorded,
        super::super::shared_playback::receiver_decision_caps(&affirming, caps.clone()),
    )
    .await;
    assert!(recorded.decision.preserve_dolby_vision);
    assert_eq!(recorded.decision.delivered_dynamic_range, "dolby_vision");
    for headers in [affirming, axum::http::HeaderMap::new()] {
        let receiver_caps =
            super::super::shared_playback::receiver_decision_caps(&headers, caps.clone());
        let shared_decision = decide(shared.clone(), receiver_caps).await;
        // The base layer: no Dolby Vision claimed preserved, converted or
        // delivered, and no strip remux beyond what the container needs.
        assert!(!shared_decision.decision.preserve_dolby_vision);
        assert!(!shared_decision.decision.convert_dolby_vision);
        assert_eq!(shared_decision.decision.delivered_dynamic_range, "hdr10");
        assert_eq!(
            shared_decision.decision.delivered_dolby_vision_profile,
            None
        );
        // And the same plan a Local viewer with these caps gets.
        assert_eq!(
            serde_json::to_value(&shared_decision.decision).expect("shared JSON"),
            serde_json::to_value(&local_decision.decision).expect("local JSON"),
        );
    }
    // And this is the read and the planner the Source's shared decision uses.
    let source = include_str!("../shared_playback.rs");
    let handler = &source[source
        .find("pub(super) async fn source_decision(")
        .expect("source_decision")..];
    let handler = &handler[..handler.find("\n}\n").expect("handler end")];
    let snapshot = handler
        .find(".playback_planning_snapshot(")
        .expect("plans from the planning snapshot");
    let planned = handler
        .find("stream::decision_for_source_file(state, snapshot.file,")
        .expect("decides on the snapshot's file");
    assert!(snapshot < planned);
}

/// Regression (M4 Air, 2026-11-22, 'Avatar' and '69 Minutes'): every shared
/// watch-progress beat committed on B and then answered 503
/// `sharing_body_authority_unavailable` nine milliseconds later, because the
/// receiver content guard refused a success body without Source authority.
/// B's own history is released as such; anything else unmarked is still
/// refused.
#[tokio::test]
async fn sharing_private_history_answers_pass_the_receiver_content_guard() {
    let (_, state) = super::super::tests::test_app_with_state();
    let app = Router::new()
        .route(
            "/history",
            axum::routing::post(|| async {
                receiver_private_history(StatusCode::OK, json!({"sequence": 1}))
            }),
        )
        .route(
            "/conflict",
            axum::routing::post(|| async {
                receiver_private_history(
                    StatusCode::CONFLICT,
                    json!({"code": "sharing_progress_stale", "current_sequence": 2}),
                )
            }),
        )
        .route(
            "/unmarked",
            axum::routing::post(|| async {
                (StatusCode::OK, Json(json!({"sequence": 1}))).into_response()
            }),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            receiver_content_guard,
        ))
        .with_state(state);
    for (path, status) in [
        ("/history", StatusCode::OK),
        ("/conflict", StatusCode::CONFLICT),
        ("/unmarked", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("guarded response");
        assert_eq!(response.status(), status, "{path}");
        if status == StatusCode::OK {
            assert_eq!(
                response
                    .headers()
                    .get(axum::http::header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok()),
                Some("no-store")
            );
        }
    }
    // Both B-private history writers answer through the marker.
    let source = include_str!("../shared_library.rs");
    for handler in ["async fn viewer_progress(", "async fn viewer_watched("] {
        let body = &source[source.find(handler).expect(handler)..];
        let body = &body[..body[1..]
            .find("\nasync fn ")
            .map_or(body.len(), |end| end + 1)];
        assert!(body.contains("receiver_private_history("), "{handler}");
        assert!(!body.contains(".into_response())"), "{handler}");
    }
}

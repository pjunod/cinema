//! Real Source fixture qualification of the direct lane: actual voter, actual
//! grant, actual decision engine, the actual peer router over HTTP/1 and 2.
use super::*;
use crate::http::sharing_direct_wire::{DecodedSourceDirectStart, DirectMethod};
use axum::http::{header, HeaderValue, Method, StatusCode};
use serde_json::json;
use std::{sync::Arc, time::Duration};

use super::super::{
    real_source_start_fixture_with,
    tests::{actual_resource_request, live_source_owner, recover_held_bindings},
    RealSourceStartFixture, SourceFixtureMode,
};

async fn direct_start(
    fixture: &RealSourceStartFixture,
    request: &Value,
) -> Result<axum::response::Response, ApiError> {
    fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(serde_json::to_vec(request).expect("canonical recipe")),
    )
    .await
}

async fn status_code(result: Result<axum::response::Response, ApiError>) -> (StatusCode, Value) {
    use axum::response::IntoResponse;
    let response = match result {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("bounded body");
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

struct DirectSession {
    known: Value,
    request_id: String,
    length: u64,
    path: std::path::PathBuf,
}

async fn stable_direct_fixture() -> RealSourceStartFixture {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    fixture
}

async fn started(fixture: &RealSourceStartFixture) -> DirectSession {
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    started_with(fixture, recipe).await
}
async fn started_with(fixture: &RealSourceStartFixture, recipe: Value) -> DirectSession {
    let response = direct_start(fixture, &recipe).await.expect("direct Start");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("direct envelope");
    let decoded =
        DecodedSourceDirectStart::parse(&bytes, &fixture.reference).expect("strict direct Start");
    let snapshot = fixture
        .state
        .store
        .playback_planning_snapshot(1, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning read")
        .expect("fixture file");
    assert_eq!(decoded.direct().length, snapshot.file.size as u64);
    assert_eq!(decoded.direct().mime, "video/mp4");
    let mut known = recipe.clone();
    known["incarnation_id"] = json!(decoded.incarnation_id());
    known["session_id"] = json!(decoded.direct().session_id);
    known["control_epoch"] = json!(decoded.direct().control_epoch);
    DirectSession {
        request_id: recipe["session"]["request_id"]
            .as_str()
            .expect("request")
            .to_owned(),
        known,
        length: decoded.direct().length,
        path: snapshot.file.path.clone(),
    }
}

fn direct_body(session: &DirectSession, demand: &DirectByteRequest) -> Vec<u8> {
    let mut value = session.known.clone();
    value["direct"] = serde_json::to_value(demand).expect("demand");
    serde_json::to_vec(&value).expect("direct request")
}

fn direct_url(
    address: std::net::SocketAddr,
    fixture: &RealSourceStartFixture,
    session: &DirectSession,
    operation: &str,
) -> String {
    format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions/{}/{operation}",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str(),
        session.request_id
    )
}

struct Peer {
    address: std::net::SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>,
}
async fn peer(state: &crate::state::AppState, gate: Option<Arc<SourceReadJobGate>>) -> Peer {
    let mut app = crate::http::sharing::peer_router(state.clone());
    if let Some(gate) = gate {
        app = app.layer(axum::Extension(gate));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        app,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    Peer {
        address,
        stop,
        server,
    }
}
impl Peer {
    async fn stop(self) {
        let _ = self.stop.send(());
        assert_eq!(
            self.server.await.expect("server").expect("shutdown"),
            crate::HttpDrain::Complete
        );
    }
}

fn request_headers(values: &[&str], if_range: bool) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    for value in values {
        headers.append(header::RANGE, HeaderValue::from_str(value).expect("range"));
    }
    if if_range {
        headers.insert(
            header::IF_RANGE,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
    }
    headers
}

/// The Source direct answer equals Local `serve_file_range` on the same file
/// for the same request: status, the full header set and the exact bytes.
async fn assert_matches_local(
    fixture: &RealSourceStartFixture,
    session: &DirectSession,
    peer: &Peer,
    cases: &[(Method, Vec<String>, bool)],
) {
    let url = direct_url(peer.address, fixture, session, "direct");
    for h2 in [false, true] {
        for (method, values, if_range) in cases {
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            let headers = request_headers(&values, *if_range);
            let local = crate::http::stream::serve_file_range(
                &session.path,
                &headers,
                method,
                Some(session.length),
            )
            .await
            .expect("Local direct answer");
            let demand = DirectByteRequest::from_request(method, &headers).expect("relayable");
            let source = actual_resource_request(
                peer.address,
                h2,
                &url,
                fixture.headers.clone(),
                direct_body(session, &demand),
            )
            .await;
            let label = format!("{method} {values:?} if_range={if_range} h2={h2}");
            let source_status = source.status();
            let local_status = local.status();
            if source_status != local_status {
                let bytes = axum::body::to_bytes(source.into_body(), 4 * 1024 * 1024)
                    .await
                    .expect("bounded Source refusal");
                panic!(
                    "{label}: Source status {source_status}, Local status {local_status}; Source refusal: {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
            assert_eq!(source_status, local_status, "{label}");
            for name in [
                header::CONTENT_TYPE,
                header::ACCEPT_RANGES,
                header::CONTENT_RANGE,
            ] {
                assert_eq!(
                    source.headers().get(&name),
                    local.headers().get(&name),
                    "{label} {name}"
                );
            }
            assert_eq!(
                source.headers().get(PLANNED_LENGTH_HEADER),
                local.headers().get(header::CONTENT_LENGTH),
                "{label}"
            );
            assert_eq!(source.headers()["cache-control"], "no-store");
            assert_eq!(
                source.headers()["cinemashare-session-id"],
                session.known["session_id"].as_str().expect("session")
            );
            let local = axum::body::to_bytes(local.into_body(), 4 * 1024 * 1024)
                .await
                .expect("Local bytes");
            let source = axum::body::to_bytes(source.into_body(), 4 * 1024 * 1024)
                .await
                .expect("Source bytes");
            assert_eq!(source, local, "{label}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_start_requires_actual_direct_decision() {
    let fixture = stable_direct_fixture().await;
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    // The player cannot take this container: A recomputes the decision with
    // the real caps and refuses; B's word that it is direct counts for nothing.
    let mut remux = recipe.clone();
    remux["session"]["request_id"] = json!(Uuid::new_v4());
    remux["session"]["caps"]["containers"] = json!(["webm"]);
    let (status, body) = status_code(direct_start(&fixture, &remux).await).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "sharing_start_unsupported");
    let mut rendered = recipe.clone();
    rendered["session"]["request_id"] = json!(Uuid::new_v4());
    rendered["session"]["native_subtitles"] = json!(true);
    let (status, _) = status_code(direct_start(&fixture, &rendered).await).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut unknown = recipe.clone();
    unknown["session"]["request_id"] = json!(Uuid::new_v4());
    unknown["session"]["presentation"] = json!("progressive");
    let (status, _) = status_code(direct_start(&fixture, &unknown).await).await;
    assert_ne!(status, StatusCode::OK);
    let session = started(&fixture).await;
    // The same request ID as HLS is different intent, never a replay.
    let mut hls = recipe.clone();
    hls["session"]["presentation"] = json!("vod");
    let (status, _) = status_code(direct_start(&fixture, &hls).await).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The exact direct request replays the same published session.
    let replay = direct_start(&fixture, &recipe).await.expect("exact replay");
    let bytes = axum::body::to_bytes(replay.into_body(), 64 * 1024)
        .await
        .expect("replay envelope");
    let decoded = DecodedSourceDirectStart::parse(&bytes, &fixture.reference).expect("replay");
    assert_eq!(
        decoded.direct().session_id,
        session.known["session_id"].as_str().expect("session")
    );
    // A direct session has no HLS resources.
    let peer = peer(&fixture.state, None).await;
    let mut resource = session.known.clone();
    resource["resource"] = json!("index.m3u8");
    let response = actual_resource_request(
        peer.address,
        false,
        &direct_url(peer.address, &fixture, &session, "resources"),
        fixture.headers.clone(),
        serde_json::to_vec(&resource).expect("resource"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    peer.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_counts_grant_and_source_slots() {
    // Retain the production refusal stage when this real Source start fails.
    let _ = tracing_subscriber::fmt()
        .with_env_filter("plurx::sharing=warn")
        .with_test_writer()
        .try_init();
    let mut fixture = stable_direct_fixture().await;
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    for n in 0..4 {
        let mut next = recipe.clone();
        next["session"]["request_id"] = json!(Uuid::new_v4());
        next["session"]["playback_id"] = json!(format!("direct-player-{n}"));
        let (status, body) = status_code(direct_start(&fixture, &next).await).await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    // Direct sessions hold the same per-grant Source slots as VOD sessions.
    let mut fifth = recipe.clone();
    fifth["session"]["request_id"] = json!(Uuid::new_v4());
    fifth["session"]["playback_id"] = json!("direct-player-4");
    let (status, body) = status_code(direct_start(&fixture, &fifth).await).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["code"], "sharing_start_capacity");
    let mut vod = recipe.clone();
    vod["session"]["presentation"] = json!("vod");
    vod["session"]["copy"] = json!(true);
    vod["session"]["height"] = json!(180);
    vod["session"]["quality_auto"] = json!(false);
    vod["session"]["request_id"] = json!(Uuid::new_v4());
    vod["session"]["playback_id"] = json!("vod-player");
    // A copy is a bounded view, asked for by the client and its receiver.
    vod["session"]["caps"]["transports"]
        .as_array_mut()
        .expect("fixture transports")
        .push(json!("hls-bounded-range-v1"));
    fixture.headers.insert(
        receiver_presentation::RECEIVER_HEADER,
        HeaderValue::from_static(receiver_presentation::RECEIVER_HEADER_VALUE),
    );
    let (status, _) = status_code(direct_start(&fixture, &vod).await).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_range_matches_local_serve_file_range() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let peer = peer(&fixture.state, None).await;
    let len = session.length;
    let s = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let cases = vec![
        (Method::GET, s(&[]), false),
        (Method::HEAD, s(&[]), false),
        (Method::GET, s(&["bytes=0-0"]), false),
        (Method::GET, s(&["bytes=2-40"]), false),
        (Method::GET, s(&["bytes=-7"]), false),
        (Method::GET, s(&["bytes=100-"]), false),
        (Method::GET, vec![format!("bytes={}-", len - 1)], false),
        (Method::GET, vec![format!("bytes={len}-")], false),
        (Method::GET, s(&["bytes=99999999-,2-3"]), false),
        (Method::GET, s(&["bytes=0-1,bad"]), false),
        (Method::GET, s(&["items=0-1"]), false),
        (Method::GET, s(&["bytes=0-1", "bytes=2-3"]), false),
        (Method::HEAD, s(&["bytes=0-1"]), false),
    ];
    // A range finishes, but the session's lease remains. More opens
    // through either protocol must spend the same foreground allocation.
    let client = fixture.selected.local_client().expect("actual voter");
    let lease = || async {
        let mut rows = client.query_consistent(
            "SELECT lease_id FROM source_leases WHERE owner_kind='playback' AND json_extract(owner_json,'$.producer_attempt')='shared-direct'",
            hiqlite::params!(),
        ).await.expect("direct lease");
        assert_eq!(rows.len(), 1);
        rows[0].get::<String>("lease_id")
    };
    assert_matches_local(&fixture, &session, &peer, &cases[..1]).await;
    let first = lease().await;
    assert_matches_local(&fixture, &session, &peer, &cases[1..]).await;
    assert_eq!(first, lease().await);
    peer.stop().await;
    fixture.shutdown().await;
}

/// Lane run 18461 (2026-12-22): on a slow runner one range spent three
/// seconds on its authority reads, and the peer guard answered 503 although
/// the handler had 25 seconds for them. The guard may only end a request
/// that has outlived the time the route itself gives its work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_range_outlasts_the_short_peer_deadline() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let peer = peer(&fixture.state, None).await;
    let headers = request_headers(&["bytes=2-40"], false);
    let demand = DirectByteRequest::from_request(&Method::GET, &headers).expect("relayable");
    let pause = fixture
        .state
        .source_http_starts
        .discovery_pause
        .arm("source_direct_route_discovery");
    let url = direct_url(peer.address, &fixture, &session, "direct");
    let sent = fixture.headers.clone();
    let body = direct_body(&session, &demand);
    let address = peer.address;
    let answer =
        tokio::spawn(
            async move { actual_resource_request(address, false, &url, sent, body).await },
        );
    let held = pause.reached().await;
    // Longer than the guard gives a route it does not name.
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    held.release();
    let response = answer.await.expect("direct caller joined");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("bounded answer");
    assert_eq!(
        status,
        StatusCode::PARTIAL_CONTENT,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let file = std::fs::read(&session.path).expect("fixture file");
    assert_eq!(&bytes[..], &file[2..=40]);
    peer.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_if_range_ignores_range_like_local() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let peer = peer(&fixture.state, None).await;
    let s = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let cases = vec![
        (Method::GET, s(&["bytes=2-4"]), true),
        (Method::GET, s(&["bytes=99999999-"]), true),
        (Method::HEAD, s(&["bytes=2-4"]), true),
        (Method::GET, s(&[]), true),
    ];
    assert_matches_local(&fixture, &session, &peer, &cases).await;
    peer.stop().await;
    fixture.shutdown().await;
}

fn get_all() -> DirectByteRequest {
    DirectByteRequest {
        method: DirectMethod::Get,
        range: Vec::new(),
        if_range: false,
    }
}

/// One raw H2 connection, kept open and reused for every request, as the
/// pooled client of the Source's own cluster nodes holds one to the owner. A
/// pooled client could reconnect here and hide a closed one.
struct KeepAlive {
    sender: hyper::client::conn::http2::SendRequest<axum::body::Body>,
    driver: tokio::task::JoinHandle<()>,
}
impl KeepAlive {
    async fn open(address: std::net::SocketAddr) -> Self {
        let socket = tokio::net::TcpStream::connect(address)
            .await
            .expect("H2 socket");
        let (sender, driver) =
            hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                .handshake(hyper_util::rt::TokioIo::new(socket))
                .await
                .expect("H2 handshake");
        Self {
            sender,
            driver: tokio::spawn(async move { drop(driver.await) }),
        }
    }
    async fn send(
        &mut self,
        url: String,
        headers: &axum::http::HeaderMap,
        body: Vec<u8>,
    ) -> hyper::Response<hyper::body::Incoming> {
        let mut request = axum::http::Request::post(url)
            .body(axum::body::Body::from(body))
            .expect("peer request");
        *request.headers_mut() = headers.clone();
        self.sender.ready().await.expect("the connection is open");
        let response = self
            .sender
            .send_request(request)
            .await
            .expect("response on the kept connection");
        assert_eq!(response.status(), StatusCode::OK);
        response
    }
}
async fn whole(response: hyper::Response<hyper::body::Incoming>) -> axum::body::Bytes {
    axum::body::to_bytes(
        axum::body::Body::new(response.into_body()),
        64 * 1024 * 1024,
    )
    .await
    .expect("whole body")
}

/// Wait until every body has ended and only the kept connection is owed.
async fn only_the_connection_remains(actor: &crate::transcode::source_actor::SourceViewerActor) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while (
            actor.source_body_count_for_test(),
            actor.source_writer_count_for_test(),
        ) != (0, 1)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the body ended and its connection stayed open");
}

/// A connection can outlive the play it carried: Source nodes forward to the
/// owner over pooled ones. A direct play abandoned on it is idle by its own
/// bodies; the open connection is no activity on that play.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_abandoned_play_retires_while_its_connection_stays_open() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let actor = live_source_owner(&fixture).await.actor.clone();
    let peer = peer(&fixture.state, None).await;
    let mut connection = KeepAlive::open(peer.address).await;
    let response = connection
        .send(
            direct_url(peer.address, &fixture, &session, "direct"),
            &fixture.headers,
            direct_body(&session, &get_all()),
        )
        .await;
    let bytes = whole(response).await;
    assert_eq!(bytes.len() as u64, session.length);
    only_the_connection_remains(&actor).await;
    assert!(!actor.direct_idle_for_test(), "the play was just used");

    // The same connection goes on being used, for something else.
    let status = connection
        .send(
            direct_url(peer.address, &fixture, &session, "status"),
            &fixture.headers,
            serde_json::to_vec(&session.known).expect("known lineage"),
        )
        .await;
    whole(status).await;
    only_the_connection_remains(&actor).await;

    // Nothing is sent once the bound has passed: the owner looks at its next
    // 10 s heartbeat, which may come at any moment.
    actor.expire_direct_activity_for_test();
    tokio::time::timeout(
        Duration::from_secs(25),
        actor.retirement_requested_wait_for_test(),
    )
    .await
    .expect("an abandoned direct play retires while its connection stays open");
    tokio::time::timeout(Duration::from_secs(20), actor.final_settlement_for_test())
        .await
        .expect("settlement closes the connection it waits for")
        .expect("settled retirement");
    assert_eq!(actor.source_writer_count_for_test(), 0);
    tokio::time::timeout(Duration::from_secs(5), connection.driver)
        .await
        .expect("retirement closed the kept connection")
        .expect("client driver");
    peer.stop().await;
    fixture.shutdown().await;
}

/// The idle bound runs from the end of the play's last byte body, not from its
/// open: one body can carry a whole film.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_idle_runs_from_the_end_of_a_long_body() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let actor = live_source_owner(&fixture).await.actor.clone();
    let gate = Arc::new(SourceReadJobGate::default());
    let peer = peer(&fixture.state, Some(Arc::clone(&gate))).await;
    let mut connection = KeepAlive::open(peer.address).await;
    let response = connection
        .send(
            direct_url(peer.address, &fixture, &session, "direct"),
            &fixture.headers,
            direct_body(&session, &get_all()),
        )
        .await;
    // Opened longer ago than the idle bound, and still sending.
    actor.expire_direct_activity_for_test();
    assert!(!actor.direct_idle_for_test(), "an open body is activity");
    gate.release();
    whole(response).await;
    only_the_connection_remains(&actor).await;
    assert!(
        !actor.direct_idle_for_test(),
        "the bound starts when the body ends"
    );

    // A finished Status starts nothing. Its guard is held here, so no
    // heartbeat can retire the play in between.
    let (_, status) = actor
        .open_direct_start(std::time::Instant::now() + Duration::from_secs(5))
        .await
        .expect("live Status");
    actor.expire_direct_activity_for_test();
    drop(status);
    assert!(actor.direct_idle_for_test(), "Status is never activity");
    let KeepAlive { sender, driver } = connection;
    drop(sender);
    driver.await.expect("client driver");
    peer.stop().await;
    fixture.shutdown().await;
}

async fn parked_body(
    fixture: &RealSourceStartFixture,
    session: &DirectSession,
    peer: &Peer,
    gate: &Arc<SourceReadJobGate>,
) -> reqwest::Response {
    let client = reqwest::Client::builder()
        .http1_only()
        .build()
        .expect("H1 client");
    let response = client
        .post(direct_url(peer.address, fixture, session, "direct"))
        .headers(fixture.headers.clone())
        .body(direct_body(session, &get_all()))
        .send()
        .await
        .expect("direct headers");
    assert_eq!(response.status(), StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !gate.entered() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual blocking read is parked");
    response
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_body_stops_on_revocation() {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let session = started(&fixture).await;
    let gate = Arc::new(SourceReadJobGate::default());
    let peer = peer(&fixture.state, Some(Arc::clone(&gate))).await;
    let response = parked_body(&fixture, &session, &peer, &gate).await;
    let reading = tokio::spawn(async move { response.bytes().await });
    fixture
        .state
        .store
        .revoke_share(fixture.grant, crate::state::clock_ms())
        .await
        .expect("actual grant revoke");
    let read = tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .expect("revocation ends the open body")
        .expect("reader task");
    assert!(read.is_err(), "a revoked body never completes");
    gate.release();
    // Revoked: no further byte request is admitted.
    let response = actual_resource_request(
        peer.address,
        false,
        &direct_url(peer.address, &fixture, &session, "direct"),
        fixture.headers.clone(),
        direct_body(&session, &get_all()),
    )
    .await;
    assert_ne!(response.status(), StatusCode::OK);
    peer.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_read_join_before_end_receipt() {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let session = started(&fixture).await;
    let gate = Arc::new(SourceReadJobGate::default());
    let peer = peer(&fixture.state, Some(Arc::clone(&gate))).await;
    let response = parked_body(&fixture, &session, &peer, &gate).await;
    let client = reqwest::Client::builder().build().expect("End client");
    let end_url = direct_url(peer.address, &fixture, &session, "end");
    let headers = fixture.headers.clone();
    let known = serde_json::to_vec(&session.known).expect("known lineage");
    let ending = tokio::spawn(async move {
        client
            .post(end_url)
            .headers(headers)
            .body(known)
            .send()
            .await
            .expect("actual End")
            .bytes()
            .await
            .expect("receipt")
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!ending.is_finished(), "a parked read job holds settlement");
    drop(response);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !ending.is_finished(),
        "dropping the response cannot release a live read job"
    );
    assert!(!gate.complete());
    gate.release();
    let receipt = tokio::time::timeout(Duration::from_secs(15), ending)
        .await
        .expect("read joined")
        .expect("End owner");
    let receipt: Value = serde_json::from_slice(&receipt).expect("terminal receipt");
    assert_eq!(receipt["state"], "settled");
    assert_eq!(receipt["settled"], true);
    assert_eq!(receipt["session_id"], session.known["session_id"]);
    assert!(gate.complete());
    assert!(gate.file_closed());
    peer.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_end_settles_after_owner_restart() {
    Box::pin(direct_end_across_restart(false)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_end_keeps_live_receipt_after_owner_restart() {
    Box::pin(direct_end_across_restart(true)).await;
}

async fn direct_end_across_restart(end_before_restart: bool) {
    let fixture = Box::pin(stable_direct_fixture()).await;
    let session = Box::pin(started(&fixture)).await;
    let end = |peer: &Peer| {
        let address = peer.address;
        let url = direct_url(address, &fixture, &session, "end");
        let headers = fixture.headers.clone();
        let body = serde_json::to_vec(&session.known).expect("known Source lineage");
        async move {
            let response = actual_resource_request(address, true, &url, headers, body).await;
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
                .await
                .expect("End body");
            assert_eq!(
                status,
                StatusCode::OK,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
            serde_json::from_slice::<Value>(&bytes).expect("End receipt")
        }
    };
    let original = if end_before_restart {
        let original = peer(&fixture.state, None).await;
        let receipt = end(&original).await;
        original.stop().await;
        Some(receipt)
    } else {
        assert_eq!(fixture.held_source_bindings().await, 1);
        None
    };
    let restarted = Box::pin(fixture.restarted_state()).await;
    let replacement = peer(&restarted, None).await;
    let receipt = end(&replacement).await;
    assert_eq!(receipt["settled"], true);
    for field in ["incarnation_id", "session_id", "control_epoch"] {
        assert_eq!(receipt[field], session.known[field]);
    }
    assert_eq!(fixture.held_source_bindings().await, 0);
    if let Some(original) = original {
        assert_eq!(original, receipt);
    }
    assert_eq!(end(&replacement).await, receipt);
    replacement.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_owner_restart_reconciles_on_applied_boot_change() {
    Box::pin(direct_reconcile_on_boot_change()).await;
}

async fn direct_reconcile_on_boot_change() {
    let fixture = Box::pin(stable_direct_fixture()).await;
    let _session = Box::pin(started(&fixture)).await;
    let restarted = Box::pin(fixture.restarted_state()).await;
    let membership = restarted.cluster.test_membership();
    let old_boot = fixture.state.sharing.accepted_drivers.boot_id();
    let new_boot = restarted.sharing.accepted_drivers.boot_id();
    // Restore the old marker while the replacement waits for its real
    // publication. Do not manually seal the ledger or send End.
    membership.set_ingress_custody_boot(Some(old_boot));
    membership
        .publish_ingress_custody_boot()
        .await
        .expect("old marker");
    let watch = restarted
        .cluster
        .ingress_boot_watch()
        .expect("real applied watch");
    let shutdown = tokio_util::sync::CancellationToken::new();
    let recovery = tokio::spawn(super::super::superseded::reconcile_loop(
        (*restarted).clone(),
        shutdown.clone(),
    ));
    assert_eq!(fixture.held_source_bindings().await, 1);
    membership.set_ingress_custody_boot(Some(new_boot));
    membership
        .publish_ingress_custody_boot()
        .await
        .expect("replacement marker");
    tokio::time::timeout(Duration::from_secs(8), async {
        watch.changed().await;
        while fixture.held_source_bindings().await != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the applied boot event reclaims direct custody without an End");
    shutdown.cancel();
    recovery.await.expect("recovery owner joined");
    fixture.shutdown().await;
}

/// An older build's maintenance deleted the request row of a playback that
/// was still held. The release reads that row, so no restart ever freed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_owner_restart_settles_without_the_request_row() {
    Box::pin(direct_restart_without_request()).await;
}

async fn direct_restart_without_request() {
    let fixture = Box::pin(stable_direct_fixture()).await;
    let session = Box::pin(started(&fixture)).await;
    fixture
        .selected
        .local_client()
        .expect("actual voter")
        .execute("DELETE FROM media_session_requests", hiqlite::params![])
        .await
        .expect("an older member's maintenance");
    let restarted = Box::pin(fixture.restarted_state()).await;
    let replacement = peer(&restarted, None).await;
    let end_url = direct_url(replacement.address, &fixture, &session, "end");
    let end = |known: &Value| {
        actual_resource_request(
            replacement.address,
            true,
            &end_url,
            fixture.headers.clone(),
            serde_json::to_vec(known).expect("named Source lineage"),
        )
    };
    // The route still says which session this was: another is a conflict.
    let members = restarted
        .cluster
        .source_members()
        .observe()
        .await
        .expect("member observation")
        .expect("current members");
    restarted
        .store
        .restore_superseded_source_requests(
            &restarted.node_id,
            restarted.sharing.accepted_drivers.boot_id(),
            &members,
        )
        .await
        .expect("restore the request row");
    let mut other = session.known.clone();
    other["session_id"] = json!(Uuid::new_v4());
    assert_eq!(end(&other).await.status(), StatusCode::CONFLICT);
    assert_eq!(fixture.held_source_bindings().await, 1);
    assert!(
        recover_held_bindings(&fixture, &restarted, Duration::from_secs(8)).await,
        "the replacement process settles the playback"
    );
    // The receiver's late End still gets its receipt, for its own lineage.
    let response = end(&session.known).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("End body");
    let receipt: Value = serde_json::from_slice(&bytes).expect("End receipt");
    assert_eq!(receipt["settled"], true);
    for field in ["incarnation_id", "session_id", "control_epoch"] {
        assert_eq!(receipt[field], session.known[field]);
    }
    replacement.stop().await;
    fixture.shutdown().await;
}

// Creating a symlink is a Unix fixture step (Windows needs a privilege).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_symlink_or_resized_file_refuses() {
    let fixture = stable_direct_fixture().await;
    let session = started(&fixture).await;
    let peer = peer(&fixture.state, None).await;
    let url = direct_url(peer.address, &fixture, &session, "direct");
    let request = || direct_body(&session, &get_all());
    let ok = actual_resource_request(
        peer.address,
        false,
        &url,
        fixture.headers.clone(),
        request(),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    // A link at the catalogued path is never followed, even to the same bytes.
    let moved = session.path.with_extension("moved.mp4");
    std::fs::rename(&session.path, &moved).expect("move original");
    std::os::unix::fs::symlink(&moved, &session.path).expect("link in place");
    let linked = actual_resource_request(
        peer.address,
        false,
        &url,
        fixture.headers.clone(),
        request(),
    )
    .await;
    assert_eq!(linked.status(), StatusCode::SERVICE_UNAVAILABLE);
    // Moving the bytes back relinks the inode (its ctime moves), so the
    // planned object identity no longer holds for this session either.
    std::fs::remove_file(&session.path).expect("remove link");
    std::fs::rename(&moved, &session.path).expect("restore original");
    let relinked = actual_resource_request(
        peer.address,
        false,
        &url,
        fixture.headers.clone(),
        request(),
    )
    .await;
    assert_eq!(relinked.status(), StatusCode::SERVICE_UNAVAILABLE);
    // A fresh start plans the restored object and serves it.
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    recipe["session"]["request_id"] = json!(Uuid::new_v4());
    recipe["session"]["playback_id"] = json!("direct-after-restore");
    let fresh = started_with(&fixture, recipe.clone()).await;
    let fresh_url = direct_url(peer.address, &fixture, &fresh, "direct");
    let served = actual_resource_request(
        peer.address,
        false,
        &fresh_url,
        fixture.headers.clone(),
        direct_body(&fresh, &get_all()),
    )
    .await;
    assert_eq!(served.status(), StatusCode::OK);
    // A resized file is a different object: refused, never a short or long body.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&session.path)
        .expect("append");
    std::io::Write::write_all(&mut file, b"x").expect("grow");
    drop(file);
    let resized = actual_resource_request(
        peer.address,
        false,
        &fresh_url,
        fixture.headers.clone(),
        direct_body(&fresh, &get_all()),
    )
    .await;
    assert_eq!(resized.status(), StatusCode::SERVICE_UNAVAILABLE);
    // And a new start against the resized file no longer matches the scanner.
    recipe["session"]["request_id"] = json!(Uuid::new_v4());
    recipe["session"]["playback_id"] = json!("direct-after-resize");
    let (status, _) = status_code(direct_start(&fixture, &recipe).await).await;
    assert_ne!(status, StatusCode::OK);
    peer.stop().await;
    fixture.shutdown().await;
}

/// Native/SQL End precedes original typed ticket settlement. Cached reply
/// cache compacts to a genuine terminal observation, while an escaped actual
/// actor retains its full application charge until final payload destruction.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_original_restart_admission_moves_to_retained_ticket() {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let session = started(&fixture).await;
    let manager = &fixture.state.transcode;
    assert_eq!(manager.fixture_source_direct_restart_custody(), (1, 0, 0));
    let runtime = fixture
        .state
        .resource_runtime
        .as_ref()
        .expect("actual Direct runtime");
    let escaped_actor = manager
        .fixture_source_direct_actor()
        .expect("actual independently retained actor alias");
    let charged = runtime.accounting().expect("original Direct R").used;
    assert!(charged.handles > 0);
    let gate = Arc::new(SourceReadJobGate::default());
    let peer = peer(&fixture.state, Some(Arc::clone(&gate))).await;
    let response = parked_body(&fixture, &session, &peer, &gate).await;
    let fence = fixture
        .state
        .cluster
        .operations()
        .prepare_restart_fence(crate::state::clock_ms() as u64 + 60_000)
        .await
        .expect("actual planned-outage fence");
    let status = fixture.state.cluster.operations().drain_status(0).await;
    assert_eq!(status.admissions_in_flight, 1);
    assert!(!status.drained);
    let client = reqwest::Client::builder().build().expect("End client");
    let end_url = direct_url(peer.address, &fixture, &session, "end");
    let headers = fixture.headers.clone();
    let known = serde_json::to_vec(&session.known).expect("same known lineage");
    let mut ending = tokio::spawn(async move {
        client
            .post(end_url)
            .headers(headers)
            .body(known)
            .send()
            .await
            .expect("actual End")
            .bytes()
            .await
            .expect("actual End receipt")
    });
    drop(response);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut ending)
            .await
            .is_err(),
        "cancelled body/waiter must not settle the original parked native read"
    );
    assert!(!gate.complete());
    assert_eq!(
        runtime
            .accounting()
            .expect("native read still owns original R")
            .used,
        charged
    );
    assert_eq!(manager.fixture_source_direct_restart_custody(), (1, 0, 0));
    assert_eq!(
        fixture
            .state
            .cluster
            .operations()
            .drain_status(0)
            .await
            .admissions_in_flight,
        1
    );
    gate.release();
    let receipt = tokio::time::timeout(Duration::from_secs(15), ending)
        .await
        .expect("FAILURE watchdog: original read did not join")
        .expect("actual End owner");
    let receipt: Value = serde_json::from_slice(&receipt).expect("terminal receipt");
    assert_eq!(receipt["settled"], true);
    assert_eq!(receipt["session_id"], session.known["session_id"]);
    assert!(gate.complete() && gate.file_closed());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            // Original maintenance positively joins the SAME worker and moves
            // its actual ticket/guard; no synthetic completion is installed.
            fixture.state.reconcile_source_direct_for_test();
            let custody = manager.fixture_source_direct_restart_custody();
            if custody.1 == 1 {
                assert_eq!(custody.0, 0);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("FAILURE watchdog: original direct ticket handoff missing");
    let status = fixture.state.cluster.operations().drain_status(0).await;
    assert_eq!(status.admissions_in_flight, 1);
    assert!(
        !status.drained,
        "native/SQL End alone cannot discharge original ticket custody"
    );
    assert_eq!(fixture.active_source_sessions().await, 0);
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        charged
    );
    assert!(runtime
        .affected_owner_inventory()
        .snapshot()
        .expect("original owner census snapshot")
        .records()
        .any(|row| matches!(
            row.kind,
            plurx_core::adaptive_resources::owner_inventory::OwnerKind::Reference { .. }
        )));
    assert_eq!(escaped_actor.settlement_status(), Some(Ok(())));
    // Terminal HTTP cache compaction drops only its own alias. This separately
    // retained actual actor still owns charged rich allocations and the census.
    let duplicate = reqwest::Client::new()
        .post(direct_url(peer.address, &fixture, &session, "end"))
        .headers(fixture.headers.clone())
        .json(&session.known)
        .send()
        .await
        .expect("actual terminal HTTP response");
    assert_eq!(duplicate.status(), reqwest::StatusCode::OK);
    let duplicate: Value = duplicate.json().await.expect("duplicate exact End receipt");
    assert_eq!(duplicate["confirmation_id"], receipt["confirmation_id"]);
    let status = reqwest::Client::new()
        .post(direct_url(peer.address, &fixture, &session, "status"))
        .headers(fixture.headers.clone())
        .json(&session.known)
        .send()
        .await
        .expect("actual terminal HTTP response");
    assert_eq!(status.status(), reqwest::StatusCode::OK);
    let terminal: Value = status
        .json()
        .await
        .expect("actual terminal status projection");
    assert_eq!(terminal["state"], "settled");
    assert_eq!(terminal["session_id"], session.known["session_id"]);
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        charged
    );
    let late_bytes = actual_resource_request(
        peer.address,
        false,
        &direct_url(peer.address, &fixture, &session, "direct"),
        fixture.headers.clone(),
        direct_body(&session, &get_all()),
    )
    .await;
    assert!(
        !late_bytes.status().is_success(),
        "terminal cache cannot reopen a direct body"
    );
    drop(late_bytes);
    let recipe: Value =
        serde_json::from_slice(&fixture.request).expect("original complete direct recipe");
    if let Ok(replayed) = direct_start(&fixture, &recipe).await {
        assert!(
            !replayed.status().is_success(),
            "terminal Start retry cannot admit a new original owner"
        );
    }
    assert_eq!(
        runtime
            .accounting()
            .expect("same original resource accounting")
            .used,
        charged
    );
    drop(escaped_actor);
    // This exclusive fixture runs original maintenance explicitly. Even if
    // the actual finalizer returned, no completion counter can disarm before
    // maintenance positively joins that SAME handle's successful result.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let custody = manager.fixture_source_direct_restart_custody();
            assert_eq!(custody.0, 0);
            assert_eq!(custody.1, 1);
            if custody.2 == 1 {
                assert_eq!(
                    fixture
                        .state
                        .cluster
                        .operations()
                        .drain_status(0)
                        .await
                        .admissions_in_flight,
                    1
                );
                fixture.state.reconcile_source_direct_for_test();
                assert_eq!(
                    manager.fixture_source_direct_restart_custody(),
                    (0, 0, 0),
                    "only original finalizer joined Ok may remove guarded ticket"
                );
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("FAILURE watchdog: genuine original ticket/app settlement did not finish");
    assert_eq!(
        runtime
            .accounting()
            .expect("actual joined typed refund")
            .used,
        plurx_core::adaptive_resources::ResourceVector::default()
    );
    let settled = fixture.state.cluster.operations().drain_status(0).await;
    assert_eq!(settled.admissions_in_flight, 0);
    assert!(settled.drained);
    fixture
        .state
        .cluster
        .operations()
        .cancel_outage_fence(fence, 0)
        .await;
    peer.stop().await;
    fixture.shutdown().await;
}

//! plex.tv client against a loopback fake serving scrubbed real captures.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use plurx_plex::net::{candidates, ConnectionClass};
use plurx_plex::{ClientInfo, PinState, PlexToken, PlexTvClient, TvError};

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/tv/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(String, HeaderMap)>>>);

impl Seen {
    fn last(&self) -> (String, HeaderMap) {
        self.0
            .lock()
            .expect("lock")
            .last()
            .cloned()
            .expect("a request")
    }
}

#[derive(Clone)]
struct Fake {
    seen: Seen,
    pin_linked: Arc<Mutex<bool>>,
    token_ok: Arc<Mutex<bool>>,
    resources: &'static str,
}

fn json(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

async fn record(fake: &Fake, uri: &Uri, headers: &HeaderMap) {
    fake.seen
        .0
        .lock()
        .expect("lock")
        .push((uri.to_string(), headers.clone()));
}

async fn create_pin(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h).await;
    json(fixture("pin-create"))
}

async fn poll_pin(State(f): State<Fake>, Path(id): Path<i64>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h).await;
    if id != 424242 {
        return StatusCode::NOT_FOUND.into_response();
    }
    let linked = *f.pin_linked.lock().expect("lock");
    json(fixture(if linked {
        "pin-poll-linked"
    } else {
        "pin-poll-pending"
    }))
}

async fn authed(f: &Fake, uri: &Uri, h: &HeaderMap, body: &str) -> Response {
    record(f, uri, h).await;
    let ok = *f.token_ok.lock().expect("lock");
    match h.get("x-plex-token").and_then(|v| v.to_str().ok()) {
        Some("account-token") if ok => json(fixture(body)),
        _ => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn user(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    authed(&f, &uri, &h, "user-free").await
}

async fn resources(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    let body = f.resources;
    authed(&f, &uri, &h, body).await
}

async fn signout(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    record(&f, &uri, &h).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn start(resources_fixture: &'static str) -> (PlexTvClient, Fake) {
    let fake = Fake {
        seen: Seen::default(),
        pin_linked: Arc::new(Mutex::new(false)),
        token_ok: Arc::new(Mutex::new(true)),
        resources: resources_fixture,
    };
    let app = Router::new()
        .route("/api/v2/pins", post(create_pin))
        .route("/api/v2/pins/{id}", get(poll_pin))
        .route("/api/v2/user", get(user))
        .route("/api/v2/resources", get(resources))
        .route("/api/v2/users/signout", delete(signout))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = PlexTvClient::new(
        ClientInfo {
            client_identifier: "install-1".into(),
            product: "Cinema".into(),
            version: "test".into(),
            platform: "Linux".into(),
            device_name: "Cinema test".into(),
        },
        &format!("http://{addr}"),
    )
    .expect("client");
    (client, fake)
}

fn token() -> PlexToken {
    PlexToken::new("account-token").expect("token")
}

#[tokio::test]
async fn pin_lifecycle_pending_then_linked() {
    let (client, fake) = start("resources-owned").await;
    let pin = client.create_pin().await.expect("pin");
    assert_eq!((pin.id, pin.code.as_str()), (424242, "ABCD"));
    let (uri, headers) = fake.seen.last();
    assert!(uri.contains("strong=false"));
    assert_eq!(
        headers.get("x-plex-client-identifier").expect("cid"),
        "install-1"
    );
    assert_eq!(headers.get("x-plex-product").expect("product"), "Cinema");
    assert!(
        headers.get("x-plex-token").is_none(),
        "no token before linking"
    );

    assert!(matches!(
        client.poll_pin(pin.id).await.expect("poll"),
        PinState::Pending
    ));
    *fake.pin_linked.lock().expect("lock") = true;
    match client.poll_pin(pin.id).await.expect("poll") {
        PinState::Linked(t) => assert_eq!(t.expose(), "fixture-account-token-redacted"),
        PinState::Pending => panic!("expected linked"),
    }
    assert!(matches!(client.poll_pin(1).await, Err(TvError::PinExpired)));
}

#[tokio::test]
async fn account_and_token_only_in_header() {
    let (client, fake) = start("resources-owned").await;
    let account = client.account(&token()).await.expect("account");
    assert_eq!(account.username, "fixture-user-1");
    assert!(!account.subscription.active);
    let (uri, headers) = fake.seen.last();
    assert!(!uri.contains("account-token"), "token never in the URL");
    assert_eq!(headers.get("x-plex-token").expect("token"), "account-token");
    assert!(
        !format!("{account:?}").contains("fixture-account-token"),
        "account keeps no token"
    );

    *fake.token_ok.lock().expect("lock") = false;
    assert!(matches!(
        client.account(&token()).await,
        Err(TvError::Unauthorized)
    ));
}

#[tokio::test]
async fn owned_server_discovery_filters_non_servers() {
    let (client, _) = start("resources-owned").await;
    let servers = client.servers(&token()).await.expect("servers");
    assert_eq!(servers.len(), 1, "the player resource is filtered out");
    let s = &servers[0];
    assert!(s.owned);
    assert!(s.dns_rebinding_protection);
    assert_eq!(
        s.access_token.as_ref().expect("server token").expose(),
        "fixture-server-token-owner"
    );
    assert!(!format!("{s:?}").contains("fixture-server-token"));
    let cands = candidates(s);
    assert!(!cands.is_empty());
    assert!(cands.iter().all(|c| c.base_url.starts_with("https://")));
    assert_eq!(cands[0].class, ConnectionClass::Local);
}

#[tokio::test]
async fn shared_server_is_marked_not_owned() {
    let (client, _) = start("resources-shared").await;
    let servers = client.servers(&token()).await.expect("servers");
    let s = &servers[0];
    assert!(!s.owned);
    assert!(s.public_address_matches, "captured on the same LAN");
    assert_eq!(
        s.access_token.as_ref().expect("token").expose(),
        "fixture-server-token-shared"
    );
}

#[tokio::test]
async fn unknown_shapes_are_protocol_errors() {
    let app = Router::new().route(
        "/api/v2/pins",
        post(|| async { json("{\"unexpected\":true}".into()) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = PlexTvClient::new(
        ClientInfo {
            client_identifier: "i".into(),
            product: "Cinema".into(),
            version: "t".into(),
            platform: "Linux".into(),
            device_name: "d".into(),
        },
        &format!("http://{addr}"),
    )
    .expect("client");
    assert!(matches!(
        client.create_pin().await,
        Err(TvError::Protocol(_))
    ));
}

#[tokio::test]
async fn sign_out_is_best_effort() {
    let (client, fake) = start("resources-owned").await;
    client.sign_out(&token()).await.expect("sign out");
    let (uri, _) = fake.seen.last();
    assert!(uri.ends_with("/api/v2/users/signout"));
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn client_for(base: &str) -> PlexTvClient {
    PlexTvClient::new(
        ClientInfo {
            client_identifier: "i".into(),
            product: "Cinema".into(),
            version: "t".into(),
            platform: "Linux".into(),
            device_name: "d".into(),
        },
        base,
    )
    .expect("client")
}

#[tokio::test]
async fn redirect_is_refused_and_the_token_never_leaves() {
    let elsewhere = Seen::default();
    let seen = elsewhere.clone();
    let other = serve(Router::new().fallback(move |uri: Uri, h: HeaderMap| {
        let seen = seen.clone();
        async move {
            seen.0.lock().expect("lock").push((uri.to_string(), h));
            json(fixture("user-free"))
        }
    }))
    .await;
    let target = format!("{other}/api/v2/user");
    let plex = serve(Router::new().fallback(move || {
        let target = target.clone();
        async move { (StatusCode::FOUND, [("location", target)]).into_response() }
    }))
    .await;
    let client = client_for(&plex);

    assert!(matches!(
        client.account(&token()).await,
        Err(TvError::Protocol(_))
    ));
    assert!(matches!(
        client.sign_out(&token()).await,
        Err(TvError::Protocol(_))
    ));
    assert!(matches!(
        client.create_pin().await,
        Err(TvError::Protocol(_))
    ));
    assert!(
        elsewhere.0.lock().expect("lock").is_empty(),
        "the redirect target never saw a request, let alone the token"
    );
}

/// A raw HTTP/1.1 server answering every request with a chunked body of
/// `total` bytes and no Content-Length, so only the streaming cap can stop it.
async fn serve_chunked(total: usize) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                            transfer-encoding: chunked\r\nconnection: close\r\n\r\n";
                if sock.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                let chunk = vec![b' '; 64 * 1024];
                let mut sent = 0;
                while sent < total {
                    let n = chunk.len().min(total - sent);
                    let frame = format!("{n:x}\r\n");
                    if sock.write_all(frame.as_bytes()).await.is_err()
                        || sock.write_all(&chunk[..n]).await.is_err()
                        || sock.write_all(b"\r\n").await.is_err()
                    {
                        return;
                    }
                    sent += n;
                }
                let _ = sock.write_all(b"0\r\n\r\n").await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn oversized_body_is_refused() {
    const OVER: usize = 8 * 1024 * 1024 + 1;
    // Declared up front: refused before reading.
    let declared = serve(Router::new().fallback(|| async { json(" ".repeat(OVER)) })).await;
    match client_for(&declared).create_pin().await {
        Err(TvError::Protocol(m)) => assert!(m.contains("too large"), "{m}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
    // Streamed without a length: refused once the cap is crossed.
    let streamed = serve_chunked(OVER).await;
    match client_for(&streamed).create_pin().await {
        Err(TvError::Protocol(m)) => assert!(m.contains("too large"), "{m}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

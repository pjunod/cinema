//! A local stand-in for the own-node control socket only. The two real
//! HTTP servers, pin verification, peer identity, stores and owners stay in path.
use super::*;
use crate::http::sharing_playback_wire::SharedControlRefusalCode as Code;
use crate::http::{
    shared_receiver_fixture::{b_request, real_receiver_fixture},
    shared_source_playback::SourceFixtureMode,
};
use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse,
};
use plurx_core::sharing_tls::{LiveNodeTls, NodeSocket, SharingTlsListener};
use serde_json::Value;
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

async fn local_carrier(mut stream: UnixStream, target: SocketAddr) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 4096);
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8(head).unwrap();
    if head.starts_with("GET /localapi/v0/whois?addr=100.127.89.2 ") {
        stream.write_all(b"HTTP/1.0 200 OK\r\n\r\n{}").await?;
    } else if head.starts_with("POST /localapi/v0/dial ")
        && head.contains(&format!(
            "\r\nDial-Host: 100.127.89.2\r\nDial-Port: {}\r\n",
            target.port()
        ))
    {
        let mut source = TcpStream::connect(target).await?;
        stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await?;
        tokio::io::copy_bidirectional(&mut stream, &mut source).await?;
    } else {
        stream.write_all(b"HTTP/1.0 404 Not Found\r\n\r\n").await?;
    }
    Ok(())
}

#[derive(Default)]
struct Outage {
    control: Option<Code>,
    offline: AtomicBool,
    media_calls: AtomicUsize,
    stall_status: AtomicBool,
    probe: CancellationToken,
    revoke: AtomicBool,
    entered: CancellationToken,
    release: CancellationToken,
    shutdown: CancellationToken,
}

impl Outage {
    async fn intercept(
        &self,
        request: Request<Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        let operation = request.uri().path().rsplit('/').next().unwrap();
        if operation == "status" && self.stall_status.load(Ordering::Acquire) {
            self.probe.cancel();
            self.shutdown.cancelled().await;
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if let ("control", Some(terminal)) = (operation, self.control) {
            let bytes = axum::body::to_bytes(request.into_body(), 128 * 1024)
                .await
                .unwrap();
            let input: Value = serde_json::from_slice(&bytes).unwrap();
            let code = if self.revoke.load(Ordering::Acquire) {
                self.entered.cancel();
                self.release.cancelled().await;
                terminal
            } else {
                Code::StaleControl
            };
            return axum::Json(serde_json::json!({
                "reference":input["reference"], "request_id":input["session"]["request_id"],
                "incarnation_id":input["incarnation_id"], "session_id":input["session_id"],
                "control_epoch":input["control_epoch"], "refusal":{"code":code,"retry_after_ms":null}
            })).into_response();
        }
        if matches!(operation, "resources" | "direct") {
            self.media_calls.fetch_add(1, Ordering::Relaxed);
            if self.revoke.load(Ordering::Acquire) {
                self.entered.cancel();
                self.release.cancelled().await;
                use crate::sharing_client::persistence::{Answer, Terminal};
                return (
                    StatusCode::GONE,
                    axum::Json(Answer::Terminal {
                        code: Terminal::Revoked,
                    }),
                )
                    .into_response();
            }
            if self.offline.load(Ordering::Acquire) {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
        next.run(request).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_review_owner_serves_after_twenty_seconds_and_retires_on_revocation() {
    Box::pin(exercise_owner(false, None)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_review_direct_terminal_precedes_recheck_and_waiter_drop() {
    Box::pin(exercise_owner(true, None)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_review_control_receipt_retires_before_recheck_and_waiter_drop() {
    for terminal in [Code::SessionEnded, Code::OwnerLost] {
        Box::pin(exercise_owner(false, Some(terminal))).await;
    }
}

async fn exercise_owner(direct: bool, control: Option<Code>) {
    let mode = if direct {
        SourceFixtureMode::Direct
    } else {
        SourceFixtureMode::Encoded
    };
    let fixture = real_receiver_fixture("100.127.89.2".parse().unwrap(), mode).await;
    let state = &fixture.state;
    let tls = Arc::new(
        LiveNodeTls::open(&fixture.directory().join("owner-tls"), clock_ms() / 1000).unwrap(),
    );
    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = source.local_addr().unwrap();
    let path = fixture.directory().join("node.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let carrier = tokio::spawn(async move {
        let mut links = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {links.spawn(local_carrier(accepted.unwrap().0,target));},
                Some(result) = links.join_next() => {let _ = result.unwrap();},
            }
        }
    });
    state.sharing.set_route(crate::sharing_route::Saved::OWN);
    state.sharing.observe_host_setup(
        Default::default(),
        None,
        Some(NodeSocket {
            path,
            pid: std::process::id(),
        }),
    );
    fixture
        .pair(plurx_core::sharing::Endpoint {
            ipv4: "100.127.89.2".parse().unwrap(),
            ipv6: None,
            port: target.port(),
            ts_fqdn: "source.fixture.ts.net".into(),
            spki_sha256: tls.status().unwrap().0,
        })
        .await;
    let faults = Arc::new(Outage {
        control,
        ..Default::default()
    });
    let injected = faults.clone();
    let router = crate::http::sharing::peer_router((*fixture.source.state).clone()).layer(
        axum::middleware::from_fn(move |req: Request<Body>, next: axum::middleware::Next| {
            let injected = injected.clone();
            async move { injected.intercept(req, next).await }
        }),
    );
    let source_task = tokio::spawn(crate::serve_http(
        SharingTlsListener::new(source, tls),
        router,
        faults.shutdown.clone().cancelled_owned(),
        crate::HTTP_TIMEOUTS,
    ));
    let receiver = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = receiver.local_addr().unwrap();
    let b_task = tokio::spawn(crate::serve_http(
        receiver,
        crate::http::router(state.clone()),
        faults.shutdown.clone().cancelled_owned(),
        crate::HTTP_TIMEOUTS,
    ));
    let login = &fixture.original_login;
    let details = format!(
        "/api/v1/shared/imports/{}/items/{}",
        fixture.import_id,
        fixture.source.reference.item_id.as_str()
    );
    let (status, _, bytes) = b_request(address, true, "GET", &details, login, Vec::new()).await;
    assert_eq!(status, StatusCode::OK, "B details");
    let details: Value = serde_json::from_slice(&bytes).unwrap();
    let base = details["files"][0]["file_base"].as_str().unwrap();
    let path = format!(
        "{base}/{}",
        if direct { "playback" } else { "hls/sessions" }
    );
    let recipe: Value = serde_json::from_slice(&fixture.source.request).unwrap();
    let (status, _, bytes) = b_request(
        address,
        true,
        "POST",
        &path,
        login,
        serde_json::to_vec(&recipe["session"]).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "B Start");
    let start: Value = serde_json::from_slice(&bytes).unwrap();
    let session: Uuid = start["session_id"].as_str().unwrap().parse().unwrap();
    let actor = state.sharing.receiver_starts.by_session(session).unwrap();
    let url = if direct {
        start["url"].as_str().unwrap().to_owned()
    } else {
        format!("/api/v1/hls/{session}/init.mp4")
    };
    let get = || b_request(address, true, "GET", &url, login, Vec::new());
    faults.stall_status.store(true, Ordering::Release);
    let (_, prior, _) = actor.current_delivery_attachment(state).await.unwrap();
    if !direct && control.is_none() {
        for object in ["seg99999.m4s", "subs/2/seg00000.vtt"] {
            let (status, _, bytes) = b_request(
                address,
                true,
                "GET",
                &format!("/api/v1/hls/{session}/{object}"),
                login,
                Vec::new(),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{object}");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
                "sharing_resource_unsupported"
            );
        }
        faults.offline.store(true, Ordering::Release);
        let since = tokio::time::Instant::now();
        let (status, headers, bytes) = get().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers["retry-after"], "1");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
            "sharing_source_reconnecting"
        );
        tokio::time::sleep_until(since + Duration::from_secs(20)).await;
        assert!(
            faults.probe.is_cancelled(),
            "owner did not attempt its probe"
        );
        let (_, later, _) = actor.current_delivery_attachment(state).await.unwrap();
        assert_eq!(later.owner.session_id, session);
        assert_eq!(later.owner.incarnation_id, prior.owner.incarnation_id);
        assert!(
            later.owner.lease_expires_at_ms > prior.owner.lease_expires_at_ms,
            "actual binding must contain a renewed lease"
        );
        faults.offline.store(false, Ordering::Release);
    }
    let before = actor.0.contact.last_progress_at().unwrap();
    let (status, _, bytes) = get().await;
    assert_eq!(status, StatusCode::OK, "same owner serves media");
    assert!(bytes.windows(4).any(|w| w == b"ftyp"));
    assert!(
        actor.0.contact.last_progress_at().unwrap() > before,
        "the media writer recorded progress"
    );
    if direct || control.is_some() {
        // Stall a real probe and park the exact owner lock between dispatch
        // and the authenticated reply. Cancellation must not hide it.
        tokio::time::timeout(Duration::from_secs(12), faults.probe.cancelled())
            .await
            .unwrap();
        let send_control = || async {
            let tuple = actor.receiver_tuple().unwrap();
            let request = control::tests::request(&tuple);
            actor
                .shared_control(
                    state,
                    &tuple,
                    &request,
                    Instant::now() + Duration::from_secs(5),
                )
                .await
        };
        if control.is_some() {
            let Ok(control::SharedControlAnswer::Refused(stale)) = send_control().await else {
                panic!("expected validated nonterminal control refusal")
            };
            assert_eq!(stale.code, Code::StaleControl);
            assert!(!actor.0.stop.is_cancelled());
        }
        faults.revoke.store(true, Ordering::Release);
        let mut reader = Box::pin(async {
            if direct {
                let _ = get().await;
            } else {
                let _ = send_control().await;
            }
        });
        tokio::select! {
            _=faults.entered.cancelled() => {},
            _=&mut reader => panic!("peer exchange did not park"),
        }
        let held = actor.0.lease_observation.lock().await;
        faults.release.cancel();
        tokio::time::timeout(Duration::from_secs(2), actor.0.stop.cancelled())
            .await
            .expect("terminal recorded before local recheck");
        drop(reader);
        drop(held);
    } else {
        faults.offline.store(true, Ordering::Release);
        assert_eq!(
            state
                .store
                .assign_share_viewers(fixture.import_id, 2, Vec::new(), clock_ms())
                .await
                .unwrap(),
            plurx_core::sharing::MutationOutcome::Applied
        );
        let calls = faults.media_calls.load(Ordering::Relaxed);
        assert_ne!(
            get().await.0,
            StatusCode::OK,
            "authority loss closes delivery immediately"
        );
        assert_eq!(
            faults.media_calls.load(Ordering::Relaxed),
            calls,
            "denied locally before reaching the offline peer"
        );
        tokio::time::timeout(Duration::from_secs(12), actor.0.stop.cancelled())
            .await
            .expect("owner must retire on its next local renewal");
    }
    assert!(actor.0.state.lock().unwrap().retirement_started);
    assert_ne!(get().await.0, StatusCode::OK);
    faults.stall_status.store(false, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(40), async {
        while fixture.source.active_source_sessions().await != 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Source End");
    faults.shutdown.cancel();
    b_task.await.unwrap().unwrap();
    source_task.await.unwrap().unwrap();
    carrier.abort();
    let _ = carrier.await;
    fixture.shutdown().await;
}

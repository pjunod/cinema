use super::*;
use crate::http::hls::PreparedSourcePlaybackResponse;
use serde_json::json;

mod captions;
mod census_order;
mod resume;

/// The Source actor emits this worker result only for a validated pending
/// title qualification. Its public reply has a closed retry contract.
#[tokio::test]
async fn sharing_source_http_pending_verdict_maps_to_typed_not_yet() {
    use axum::response::IntoResponse;
    let response =
        SourceStartFailure::from(crate::transcode::source_actor::SourceWorkerError::NotYet)
            .response()
            .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[axum::http::header::RETRY_AFTER], "1");
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .expect("bounded pending-verdict body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("typed pending body");
    assert_eq!(body["code"], "sharing_source_not_prepared");
}
pub(super) async fn actual_resource_request(
    address: std::net::SocketAddr,
    h2: bool,
    url: &str,
    headers: HeaderMap,
    body: Vec<u8>,
) -> axum::response::Response {
    if !h2 {
        let client = reqwest::Client::builder()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("H1 client");
        let response = client
            .post(url)
            .headers(headers)
            .header("connection", "close")
            .body(body)
            .send()
            .await
            .expect("H1 response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.bytes().await.expect("actual bytes");
        let mut response = axum::response::Response::new(axum::body::Body::from(bytes));
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        return response;
    }
    let socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("H2 socket");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("H2 handshake");
    let driver = tokio::spawn(driver);
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(url)
        .body(axum::body::Body::from(body))
        .expect("H2 request");
    *request.headers_mut() = headers;
    let response = sender.send_request(request).await.expect("H2 response");
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(axum::body::Body::new(body), 4 * 1024 * 1024)
        .await
        .expect("actual bounded resource bytes");
    drop(sender);
    driver.abort();
    let _ = driver.await;
    axum::response::Response::from_parts(parts, axum::body::Body::from(bytes))
}
/// Production 2026-12-21 (3 Body Problem S1E1 and the film Air): a
/// receiver plays a whole share over a few keep-alive connections, and each
/// finished response kept its place among the 64 open ones until its
/// connection closed. Forty seconds in, every Status and segment was refused
/// and the play died. A finished response is no open transfer: the connection
/// carries any number of them, and one owner per connection is all settlement
/// still waits for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_finished_responses_leave_a_keep_alive_connection_usable() {
    use std::time::{Duration, Instant};
    for h2 in [false, true] {
        let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(crate::serve_http(
            listener,
            super::super::sharing::peer_router((*fixture.state).clone()),
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        let sessions = format!(
            "http://{address}/sharing/v1/items/{}/files/{}/sessions",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        );
        // The Start's own connection closes, so what follows is one connection.
        let response = actual_resource_request(
            address,
            true,
            &sessions,
            fixture.headers.clone(),
            fixture.request.clone(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "range Start");
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("Start envelope");
        let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
            .expect("strict Source envelope");
        let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
        let request = recipe["session"]["request_id"]
            .as_str()
            .expect("request")
            .to_owned();
        recipe["incarnation_id"] = json!(decoded.incarnation_id());
        recipe["session_id"] = json!(decoded.response().session_id);
        recipe["control_epoch"] = json!(
            decoded
                .response()
                .control
                .as_ref()
                .expect("control")
                .control_epoch
        );
        let body = serde_json::to_vec(&recipe).expect("status body");
        let entry = fixture
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("registry")
            .first()
            .cloned()
            .expect("actual entry");
        let actor = entry
            .wait(Instant::now() + Duration::from_secs(1))
            .await
            .expect("actual actor")
            .actor
            .clone();
        let settled_to = |bodies: usize, writers: usize| {
            let actor = actor.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while (
                        actor.source_body_count_for_test(),
                        actor.source_writer_count_for_test(),
                    ) != (bodies, writers)
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "h2={h2}: wanted {bodies} bodies and {writers} writers, have {} and {}",
                        actor.source_body_count_for_test(),
                        actor.source_writer_count_for_test()
                    )
                });
            }
        };
        settled_to(0, 0).await;

        // One raw connection: a pooled client could reconnect and hide the
        // refusal, so a closed connection fails the send here instead.
        let socket = hyper_util::rt::TokioIo::new(
            tokio::net::TcpStream::connect(address)
                .await
                .expect("keep-alive socket"),
        );
        let (mut h1_sender, mut h2_sender) = (None, None);
        let driver = if h2 {
            let (sender, driver) =
                hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .handshake::<_, axum::body::Body>(socket)
                    .await
                    .expect("H2 handshake");
            h2_sender = Some(sender);
            tokio::spawn(async move { drop(driver.await) })
        } else {
            let (sender, driver) =
                hyper::client::conn::http1::handshake::<_, axum::body::Body>(socket)
                    .await
                    .expect("H1 handshake");
            h1_sender = Some(sender);
            tokio::spawn(async move { drop(driver.await) })
        };
        // Past both former bounds: 32 monitors on a connection, 64 open bodies.
        let (mut round, mut refused) = (0, 0);
        while round < 80 {
            let mut status = axum::http::Request::builder()
                .method("POST")
                .uri(format!("{sessions}/{request}/status"))
                .body(axum::body::Body::from(body.clone()))
                .expect("Status request");
            *status.headers_mut() = fixture.headers.clone();
            let response = if let Some(sender) = h2_sender.as_mut() {
                sender.ready().await.expect("the H2 connection is open");
                sender.send_request(status).await
            } else {
                let sender = h1_sender.as_mut().expect("H1 sender");
                sender.ready().await.expect("the H1 connection is open");
                status.headers_mut().insert(
                    axum::http::header::HOST,
                    address.to_string().parse().expect("host"),
                );
                sender.send_request(status).await
            }
            .unwrap_or_else(|error| panic!("h2={h2} response {round}: {error}"));
            let held = actor.source_body_count_for_test();
            let code = response.status();
            let answer = axum::body::Body::new(response.into_body());
            let answer = axum::body::to_bytes(answer, 4 * 1024 * 1024)
                .await
                .expect("whole Status");
            if code == StatusCode::OK
                && super::super::decode_source_start_response(&answer, &fixture.reference).is_ok()
            {
                (round, refused) = (round + 1, 0);
                continue;
            }
            // A runner that stalls past a Store bound is told so, by the code
            // of the read that missed it or by a Status without the session's
            // response, and a receiver asks again. A full body table is told
            // the same way, so the finished responses must hold no place, now
            // or once settled, and a refusal that does not pass is a failure.
            let unanswered = serde_json::from_slice::<Value>(&answer).is_ok_and(|answer| {
                code == StatusCode::OK
                    || code == StatusCode::SERVICE_UNAVAILABLE
                        && [
                            "sharing_source_retry",
                            "sharing_authority_unavailable",
                            "sharing_body_authority_unavailable",
                            "sharing_playback_authority_unavailable",
                        ]
                        .iter()
                        .any(|known| answer["code"] == *known)
            });
            let answer = String::from_utf8_lossy(&answer);
            assert!(unanswered, "h2={h2} Status {round}: {code} {answer}");
            assert!(held < 32, "h2={h2} Status {round}: {held} bodies held");
            // The first answered Status is what gives the connection its owner.
            settled_to(0, usize::from(round > 0)).await;
            refused += 1;
            assert!(refused < 10, "h2={h2} Status {round}: {code} {answer}");
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        settled_to(0, 1).await;
        assert_eq!(actor.settlement_status(), None, "the session is live");

        // The durable ledger must still be checked for every resource.
        // Its existing open slot is replayed without a register or ACK.
        if let Some(sender) = h2_sender.as_mut() {
            let writes = || {
                entry
                    .registration_gate
                    .1
                    .load(std::sync::atomic::Ordering::Relaxed)
            };
            assert!(writes() > 0, "an actual connection registered");
            let mut resource = "index.m3u8".to_owned();
            // A spent viewer budget must elicit a typed retry and leave
            // the same channel usable for the next request.
            for (i, budget_ms) in [1u32, 500, 500, 8000, 8000, 8000].into_iter().enumerate() {
                // Park discovery and then the principal's real registration
                // gate. Both expire at the inner work deadline.
                let held = if i == 2 {
                    Some(
                        entry
                            .registration_gate
                            .acquire(Instant::now() + Duration::from_secs(2))
                            .await
                            .expect("hold registration"),
                    )
                } else {
                    None
                };
                let before = writes();
                recipe["resource"] = json!(resource);
                let mut request = axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("{sessions}/{request}/resources"))
                    .body(axum::body::Body::from(
                        serde_json::to_vec(&recipe).expect("resource recipe"),
                    ))
                    .expect("resource request");
                *request.headers_mut() = fixture.headers.clone();
                request
                    .headers_mut()
                    .insert("x-plurx-budget-ms", budget_ms.into());
                let reply = if i == 1 {
                    let pause = fixture
                        .state
                        .source_http_starts
                        .discovery_pause
                        .arm("resource_discovery");
                    let (reached, reply) = tokio::time::timeout(Duration::from_secs(2), async {
                        tokio::join!(pause.reached(), sender.send_request(request))
                    })
                    .await
                    .expect("discovery deadline");
                    reached.release();
                    reply
                } else {
                    sender.send_request(request).await
                }
                .expect("H2 resource");
                drop(held);
                let status = reply.status();
                if i < 3 {
                    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                    assert_eq!(reply.headers()[axum::http::header::RETRY_AFTER], "1");
                    let answer =
                        axum::body::to_bytes(axum::body::Body::new(reply.into_body()), 4096)
                            .await
                            .expect("typed refusal");
                    assert_eq!(
                        serde_json::from_slice::<Value>(&answer).expect("retry JSON")["code"],
                        crate::sharing_client::SOURCE_LIVE_RETRY_CODE
                    );
                    continue;
                }
                assert_eq!(status, StatusCode::OK);
                let bytes =
                    axum::body::to_bytes(axum::body::Body::new(reply.into_body()), 4 * 1024 * 1024)
                        .await
                        .expect("whole resource");
                assert!(!bytes.is_empty());
                if i == 3 {
                    resource = std::str::from_utf8(&bytes)
                        .expect("media playlist")
                        .lines()
                        .find(|line| !line.starts_with('#') && !line.is_empty())
                        .expect("segment URI")
                        .to_owned();
                } else {
                    assert_eq!(writes() - before, 0, "durable custody writes per segment");
                }
            }
        }
        // The connection still has an owner: retiring the Source closes it,
        // and settles only after it has closed.
        let retire = tokio::spawn({
            let actor = actor.clone();
            async move { actor.retire_for_test().await }
        });
        tokio::time::timeout(Duration::from_secs(20), retire)
            .await
            .expect("retirement closes the idle keep-alive connection")
            .expect("retire task")
            .expect("settled retirement");
        assert_eq!(actor.source_writer_count_for_test(), 0);
        tokio::time::timeout(Duration::from_secs(5), driver)
            .await
            .expect("retirement closed the client's connection")
            .expect("client driver");
        drop((h1_sender, h2_sender));
        stop.send(()).expect("stop");
        server.await.expect("server task").expect("server shutdown");
        fixture.shutdown().await;
    }
}
/// Planning may wait on actual filesystem/Store work longer than the five-
/// second member-proof lifetime. This ages the old placement of that proof,
/// not the intent or the actual singleton's continuously running heartbeat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_direct_claim_observes_members_after_slow_preparation() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let pause = fixture
        .state
        .source_http_starts
        .preparation_finished_pause
        .arm("Source preparation finished before claim observation");
    let state = (*fixture.state).clone();
    let headers = fixture.headers.clone();
    let reference = fixture.reference.clone();
    let request = fixture.request.clone();
    let starting = tokio::spawn(async move {
        fixture_start(
            axum::extract::State(state),
            headers,
            axum::extract::Path((
                reference.item_id.as_str().to_owned(),
                reference.file_id.as_str().to_owned(),
            )),
            axum::body::Body::from(request),
        )
        .await
    });
    let held = pause.reached().await;
    // The old observation necessarily precedes this rendezvous. Wait for the
    // actual Store wall clock to exceed its 5,000ms limit; virtual Tokio time
    // cannot expire that proof. Every sleep is derived from this wall target.
    let expired_after_ms = crate::state::clock_ms() + 5_000;
    loop {
        let remaining_ms = expired_after_ms.saturating_sub(crate::state::clock_ms());
        if remaining_ms < 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis((remaining_ms + 1) as u64)).await;
    }
    held.release();
    let response = starting
        .await
        .expect("actual Direct Start task")
        .expect("claim uses a member observation made after preparation");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("actual Direct Start body");
    let decoded = crate::http::sharing_direct_wire::DecodedSourceDirectStart::parse(
        &bytes,
        &fixture.reference,
    )
    .expect("exact actual Direct Start lineage");
    let input = parse_start_request(
        &fixture.request,
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str(),
    )
    .expect("original exact request");
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("actual retained Source task")
        .iter()
        .find(|entry| entry.identity.request_id == input.request_id)
        .cloned()
        .expect("the exact Start retained its actual factory owner");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual Direct factory");
    let binding = owned.assignment.binding();
    assert_eq!(binding.incarnation_id(), decoded.incarnation_id());
    assert_eq!(binding.request_id(), input.request_id.to_string());
    assert_eq!(binding.playback_id(), input.session.playback_id);
    let source_headers: SourceHeaders = fixture.headers.clone().into();
    let viewer = viewer_hash(&source_headers).expect("actual authenticated viewer");
    assert_eq!(
        binding.principal(),
        &plurx_core::playback_principal::PlaybackPrincipal::sharing(fixture.grant, &viewer)
            .expect("actual grant principal")
    );
    assert_eq!(binding.source_server_id(), fixture.reference.server_id);
    assert_eq!(binding.catalogue_epoch(), fixture.reference.catalogue_epoch);
    assert_eq!(binding.library_id(), &fixture.reference.library_id);
    assert_eq!(binding.item_id(), &fixture.reference.item_id);
    assert_eq!(binding.file_id(), &fixture.reference.file_id);
    assert_eq!(binding.file_revision(), &fixture.reference.revision);
    assert!(owned.actor.is_direct());
    let (direct, guard) = owned
        .actor
        .open_direct_start(Instant::now() + Duration::from_secs(5))
        .await
        .expect("actual factory retains its held unchanged source file");
    assert_eq!(direct.session_id, decoded.direct().session_id);
    assert!(direct.length > 0);
    drop(guard);
    tokio::time::timeout(Duration::from_secs(15), owned.actor.retire_for_test())
        .await
        .expect("actual Direct factory joins")
        .expect("actual source custody settles");
    drop(owned);
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_initialization_overlapping_real_h2_registration_starts_and_ends() {
    actual_source_initialization_interleave(InitializationAssertionCase::CurrentAuthority).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_initialization_old_accounting_snapshot_returns_503() {
    actual_source_initialization_interleave(
        InitializationAssertionCase::AccountingSnapshotCounterfactual,
    )
    .await;
}
#[derive(Clone, Copy)]
enum InitializationAssertionCase {
    CurrentAuthority,
    AccountingSnapshotCounterfactual,
}
async fn actual_source_initialization_interleave(assertion_case: InitializationAssertionCase) {
    use plurx_core::store::sharing_source_ingress_custody::pause_source_ingress_initialization_for_fixture;
    use std::time::{Duration, Instant};

    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeNativeCopy, None).await;
    let mut recipe: Value =
        serde_json::from_slice(&fixture.request).expect("complete native recipe");
    let request_id = recipe["session"]["request_id"]
        .as_str()
        .expect("request UUID")
        .to_owned();
    let mut pause = pause_source_ingress_initialization_for_fixture(&request_id);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("actual Source listener");
    let address = listener.local_addr().expect("actual Source address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let base = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let start_url = base.clone();
    let start_headers = fixture.headers.clone();
    let start_body = fixture.request.clone();
    let starting = tokio::spawn(async move {
        actual_resource_request(address, true, &start_url, start_headers, start_body).await
    });
    let (assignment, captured_revision) =
        tokio::time::timeout(Duration::from_secs(15), pause.reached())
            .await
            .expect("initializer reached its actual ledger read")
            .expect("captured actual assignment");
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("Source entries")
        .iter()
        .find(|entry| entry.identity.request_id.to_string() == request_id)
        .cloned()
        .expect("same retained HTTP owner");
    // The actual H2 handler received Assigned while initialization was paused.
    // Let that accepted driver commit Register before the captured assertion.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let changed = entry.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let ledger = fixture
                .state
                .store
                .source_ingress_custody(&assignment)
                .await
                .expect("actual replicated ledger read")
                .expect("same Source ledger");
            if ledger.state.open().next().is_some() {
                assert!(
                    ledger.revision > captured_revision,
                    "actual Register changed the captured accounting revision"
                );
                break;
            }
            changed.await;
        }
    })
    .await
    .expect("actual H2 Register committed inside initialization's read/assertion window");
    match assertion_case {
        InitializationAssertionCase::CurrentAuthority => pause.release(),
        InitializationAssertionCase::AccountingSnapshotCounterfactual => {
            pause.release_old_accounting_assertion()
        }
    }
    let response = tokio::time::timeout(Duration::from_secs(60), starting)
        .await
        .expect("bounded actual Source Start")
        .expect("actual H2 Start task joined");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("actual Start body");
    if matches!(
        assertion_case,
        InitializationAssertionCase::AccountingSnapshotCounterfactual
    ) {
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "the actual old accounting assertion must reproduce the Source503: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).expect("actual Source refusal")["code"],
            "sharing_start_unresolved"
        );
        assert!(
            matches!(
                *entry.task.stage.lock().expect("retained failing stage"),
                SourceStartTaskStage::Assigned(_)
            ),
            "actual accounting assertion failed before factory invocation"
        );
        assert!(!fixture
            .state
            .transcode
            .has_source_worker_for_test(&assignment));
        assert!(entry
            .published
            .lock()
            .expect("actual publication")
            .is_none());
        // The H2 request helper joined its real client driver. Ask a fresh
        // actual HTTP End to retire its registered ingress and exact claim;
        // do not manufacture an absent-worker or physical-closure receipt.
        let ended = actual_resource_request(
            address,
            true,
            &format!("{base}/{request_id}/end"),
            fixture.headers.clone(),
            fixture.request.clone(),
        )
        .await;
        let end_status = ended.status();
        let bytes = axum::body::to_bytes(ended.into_body(), 128 * 1024)
            .await
            .expect("actual failed-start End body");
        assert_eq!(
            end_status,
            StatusCode::OK,
            "actual failed-start cleanup: {}",
            String::from_utf8_lossy(&bytes)
        );
        let receipt: Value =
            serde_json::from_slice(&bytes).expect("actual failed-start End receipt");
        assert_eq!(receipt["settled"], true);
        assert_eq!(
            receipt["incarnation_id"],
            json!(assignment.binding().incarnation_id())
        );
        assert_eq!(receipt["request_id"], json!(request_id));
        assert!(
            receipt.get("session_id").is_none(),
            "the failed initializer published no session"
        );
        assert!(
            entry.actual_finished(),
            "the actual retained failed-start owner settled"
        );
        assert_eq!(fixture.active_source_sessions().await, 0);
        let _ = stop.send(());
        server
            .await
            .expect("counterfactual Source server joined")
            .expect("counterfactual Source server drained");
        fixture.shutdown().await;
        return;
    }
    assert_eq!(
        status,
        StatusCode::OK,
        "actual H2 Register must not invalidate initialization; Source response={}",
        String::from_utf8_lossy(&bytes)
    );
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict actual Source Start envelope");
    assert_eq!(
        decoded.incarnation_id(),
        assignment.binding().incarnation_id()
    );
    recipe["incarnation_id"] = json!(decoded.incarnation_id());
    recipe["session_id"] = json!(decoded.response().session_id);
    recipe["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("actual control")
            .control_epoch
    );
    let operation = format!("{base}/{request_id}");
    for resource in ["init.mp4", "subs/0/seg00000.vtt"] {
        recipe["resource"] = json!(resource);
        let response = actual_resource_request(
            address,
            true,
            &format!("{operation}/resources"),
            fixture.headers.clone(),
            serde_json::to_vec(&recipe).expect("resource recipe"),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "actual resource after overlapping Register: {resource}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("actual resource bytes");
        if resource == "init.mp4" {
            assert!(
                bytes.windows(4).any(|part| part == b"ftyp"),
                "actual native video initialization file"
            );
        } else {
            assert!(std::str::from_utf8(&bytes)
                .expect("actual VTT UTF8")
                .contains("Actual HTTP Source caption"));
        }
    }
    recipe
        .as_object_mut()
        .expect("operation")
        .remove("resource");
    let response = actual_resource_request(
        address,
        true,
        &format!("{operation}/end"),
        fixture.headers.clone(),
        serde_json::to_vec(&recipe).expect("exact End recipe"),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("actual End bytes");
    assert_eq!(
        status,
        StatusCode::OK,
        "actual confirmed End: {}",
        String::from_utf8_lossy(&bytes)
    );
    let receipt: Value = serde_json::from_slice(&bytes).expect("actual End receipt");
    assert_eq!(receipt["settled"], true);
    assert_eq!(receipt["incarnation_id"], json!(decoded.incarnation_id()));
    assert_eq!(receipt["session_id"], json!(decoded.response().session_id));
    assert_eq!(receipt["request_id"], json!(request_id));
    assert_eq!(
        Uuid::parse_str(receipt["confirmation_id"].as_str().expect("confirmation"))
            .expect("confirmation UUID")
            .get_version_num(),
        4
    );
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("same physical owner");
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    assert_eq!(fixture.active_source_sessions().await, 0);
    let _ = stop.send(());
    server
        .await
        .expect("actual Source server joined")
        .expect("actual Source server drained");
    drop(owned);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_end_recovers_only_after_actual_sql_settlement_retry() {
    Box::pin(actual_source_end_sql_recovery()).await;
}
async fn actual_source_end_sql_recovery() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture().await;
    let response = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect("actual Source Start");
    axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("actual body finished");
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("entry")
        .first()
        .cloned()
        .expect("actual entry");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual owned actor");
    let client = fixture
        .selected
        .local_client()
        .expect("actual selected one-voter client");
    // Inject a real transactional failure at the actual release write. No
    // Source actor flags/proofs or physical settlement results are forged.
    client.execute("CREATE TRIGGER fixture_source_release_failure BEFORE UPDATE OF reservation_state ON sharing_source_session_bindings WHEN NEW.reservation_state='released' BEGIN SELECT RAISE(ABORT,'fixture release temporarily unavailable'); END",hiqlite::params![]).await.expect("actual transient SQL failure fixture");
    let first = entry.end(std::sync::Arc::clone(&fixture.state));
    assert_eq!(
        first
            .wait(Instant::now() + Duration::from_secs(10))
            .await
            .err(),
        Some(SourceStartFailure::Unresolved)
    );
    assert_eq!(
        owned.actor.settlement_status(),
        Some(Err(
            crate::transcode::source_actor::SourceWorkerError::Unresolved
        ))
    );
    assert!(
        std::sync::Arc::ptr_eq(&first, &entry.end(std::sync::Arc::clone(&fixture.state))),
        "failed proof remains retained before actual successful retry"
    );
    client
        .execute(
            "DROP TRIGGER fixture_source_release_failure",
            hiqlite::params![],
        )
        .await
        .expect("restore actual SQL release");
    tokio::time::timeout(Duration::from_secs(15), async {
        while owned.actor.settlement_status() != Some(Ok(())) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("same actor physically/SQL settles through owned retry");
    let recovered = entry.end(std::sync::Arc::clone(&fixture.state));
    assert!(!std::sync::Arc::ptr_eq(&first, &recovered));
    let receipt = recovered
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .expect("actual recovered receipt");
    assert!(receipt.settled);
    assert_eq!(
        receipt.incarnation_id,
        owned.assignment.binding().incarnation_id()
    );
    assert_eq!(receipt.confirmation_id.get_version_num(), 4);
    let replay = entry.end(std::sync::Arc::clone(&fixture.state));
    assert!(std::sync::Arc::ptr_eq(&recovered, &replay));
    assert_eq!(
        replay
            .wait(Instant::now() + Duration::from_secs(1))
            .await
            .expect("stable confirmation")
            .confirmation_id,
        receipt.confirmation_id
    );
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_failed_claim_and_assignment_retain_joined_exact_task_stages() {
    Box::pin(actual_source_failed_task_stages()).await;
}
async fn actual_source_failed_task_stages() {
    use std::time::{Duration, Instant};
    for assignment_failure in [false, true] {
        let fixture = real_source_start_fixture().await;
        let client = fixture.selected.local_client().expect("actual voter");
        let trigger = if assignment_failure {
            "CREATE TRIGGER fixture_source_task_failure BEFORE UPDATE OF dispatch_generation ON sharing_source_session_bindings WHEN NEW.dispatch_generation=1 BEGIN SELECT RAISE(ABORT,'fixture assignment write failure'); END"
        } else {
            "CREATE TRIGGER fixture_source_task_failure BEFORE INSERT ON sharing_source_session_bindings BEGIN SELECT RAISE(ABORT,'fixture claim write failure'); END"
        };
        client
            .execute(trigger, hiqlite::params![])
            .await
            .expect("actual transactional failure");
        let invoke = || {
            fixture_start(
                axum::extract::State((*fixture.state).clone()),
                fixture.headers.clone(),
                axum::extract::Path((
                    fixture.reference.item_id.as_str().to_owned(),
                    fixture.reference.file_id.as_str().to_owned(),
                )),
                axum::body::Body::from(fixture.request.clone()),
            )
        };
        let first = invoke()
            .await
            .expect_err("failed actual write stays unresolved");
        use axum::response::IntoResponse;
        assert_eq!(
            first.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let entry = fixture
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("retained task")
            .first()
            .cloned()
            .expect("actual owner entry");
        assert!(matches!(
            *entry.task.joined.lock().expect("actual joined task"),
            Some(SourceStartTaskJoined::Returned)
        ));
        let incarnation = {
            let stage = entry.task.stage.lock().expect("exact stage");
            if assignment_failure {
                assert!(
                    matches!(*stage, SourceStartTaskStage::Assigning(_)),
                    "retain the acquired g0 binding across failed assignment"
                );
            } else {
                assert!(
                    matches!(*stage, SourceStartTaskStage::Claiming { .. }),
                    "retain the actual intent and planned incarnation across unknown claim"
                );
            }
            stage.incarnation().expect("actual planned/claimed lineage")
        };
        assert_eq!(incarnation.get_version_num(), 4);
        assert_eq!(
            entry
                .wait(Instant::now() + Duration::from_secs(1))
                .await
                .err(),
            Some(SourceStartFailure::Unresolved)
        );
        let end = entry.end(std::sync::Arc::clone(&fixture.state));
        if assignment_failure {
            let receipt = end
                .wait(Instant::now() + Duration::from_secs(1))
                .await
                .expect("exact acquired g0 cleanup");
            assert_eq!(receipt.incarnation_id, incarnation);
            assert!(receipt.session_id.is_none());
            assert!(entry.actual_finished());
        } else {
            assert_eq!(
                end.wait(Instant::now() + Duration::from_secs(1))
                    .await
                    .err(),
                Some(SourceStartFailure::Unresolved),
                "unknown claim is never no-admission"
            );
            assert!(!entry.actual_finished());
        }
        client
            .execute(
                "DROP TRIGGER fixture_source_task_failure",
                hiqlite::params![],
            )
            .await
            .expect("restore real Store writes");
        assert_eq!(
            invoke()
                .await
                .expect_err("exact retry must not redispatch unknown outcome")
                .into_response()
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            entry
                .task
                .stage
                .lock()
                .expect("retained immutable stage")
                .incarnation(),
            Some(incarnation)
        );
        let registry = &fixture.state.source_http_starts;
        if assignment_failure {
            assert!(registry.entries.lock().expect("start capacity").is_empty());
            assert!(registry
                .settled
                .lock()
                .expect("settled receipts")
                .iter()
                .any(|settled| std::sync::Arc::ptr_eq(settled, &entry)));
        } else {
            assert!(registry
                .entries
                .lock()
                .expect("unresolved custody")
                .iter()
                .any(|retained| std::sync::Arc::ptr_eq(retained, &entry)));
            assert!(registry
                .settled
                .lock()
                .expect("settled receipts")
                .is_empty());
        }
        let original_deadline = *entry
            .end_deadline
            .get()
            .expect("original bounded End deadline");
        let retry = entry.end(std::sync::Arc::clone(&fixture.state));
        if assignment_failure {
            assert!(
                std::sync::Arc::ptr_eq(&end, &retry),
                "successful settlement keeps its exact receipt owner"
            );
        } else {
            // An errored waiter may retry the retained actual UncertainG0
            // cleanup. The failed INSERT left no binding, and its absence
            // alone proves nothing. Once the Store writes again, the End
            // fences the request there: that is the positive no-admit proof.
            assert!(!std::sync::Arc::ptr_eq(&end, &retry));
            let receipt = retry
                .wait(Instant::now() + Duration::from_secs(1))
                .await
                .expect("the fence settles an unknown claim that wrote nothing");
            assert_eq!(receipt.incarnation_id, incarnation);
            assert!(receipt.session_id.is_none());
            assert_eq!(fixture.held_source_bindings().await, 0);
            assert!(entry.actual_finished());
            assert!(
                matches!(&*entry.task.cleanup.lock().expect("retained cleanup intent"), Some(SourceUninvokedCleanup::UncertainG0 { planned_incarnation, .. }) if *planned_incarnation == incarnation)
            );
            assert_eq!(
                entry
                    .task
                    .stage
                    .lock()
                    .expect("same immutable Start stage")
                    .incarnation(),
                Some(incarnation)
            );
            assert!(registry
                .entries
                .lock()
                .expect("retained exact unresolved Start")
                .iter()
                .any(|held| std::sync::Arc::ptr_eq(held, &entry)));
            assert!(registry
                .settled
                .lock()
                .expect("no invented settlement")
                .is_empty());
        }
        assert_eq!(
            *entry.end_deadline.get().expect("same original End bound"),
            original_deadline
        );
        fixture.shutdown().await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_uninvoked_g0_cleanup_retains_failed_release_and_retries_exact_end() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture().await;
    let client = fixture.selected.local_client().expect("actual voter");
    client.execute("CREATE TRIGGER fixture_source_assignment_failure BEFORE UPDATE OF dispatch_generation ON sharing_source_session_bindings WHEN NEW.dispatch_generation=1 BEGIN SELECT RAISE(ABORT,'fixture assignment unavailable'); END", hiqlite::params![]).await.expect("actual failed assignment");
    client.execute("CREATE TRIGGER fixture_source_g0_release_failure BEFORE UPDATE OF reservation_state ON sharing_source_session_bindings WHEN NEW.reservation_state='released' BEGIN SELECT RAISE(ABORT,'fixture release unavailable'); END", hiqlite::params![]).await.expect("actual failed cleanup");
    fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect_err("failed assignment");
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("retained owner")
        .first()
        .cloned()
        .expect("actual fresh acquired owner");
    let incarnation = entry
        .task
        .stage
        .lock()
        .expect("retained stage")
        .incarnation()
        .expect("acquired lineage");
    assert!(!entry.actual_finished());
    let first = entry.end(std::sync::Arc::clone(&fixture.state));
    assert_eq!(
        first
            .wait(Instant::now() + Duration::from_secs(1))
            .await
            .err(),
        Some(SourceStartFailure::Unresolved)
    );
    assert!(entry
        .task
        .cleanup_confirmation
        .lock()
        .expect("cleanup receipt")
        .is_none());
    client
        .execute(
            "DROP TRIGGER fixture_source_g0_release_failure",
            hiqlite::params![],
        )
        .await
        .expect("restore cleanup");
    // Nobody asks this process for that End again. A registry with a free
    // slot leaves the release owed; a full one collects it for the next Start.
    let registry = &fixture.state.source_http_starts;
    registry.settle_owed(&fixture.state).await;
    assert!(!entry.actual_finished());
    let fill = |slots: usize| {
        let mut entries = registry.entries.lock().expect("registry slots");
        entries.resize(slots, std::sync::Arc::clone(&entry));
    };
    fill(REGISTRY_SLOTS);
    registry.settle_owed(&fixture.state).await;
    fill(1);
    assert!(entry.actual_finished());
    assert_eq!(fixture.held_source_bindings().await, 0);
    let recovered = entry.end(std::sync::Arc::clone(&fixture.state));
    let receipt = recovered
        .wait(Instant::now() + Duration::from_secs(2))
        .await
        .expect("actual g0 cleanup");
    assert_eq!(receipt.incarnation_id, incarnation);
    assert!(receipt.session_id.is_none());
    assert!(entry.actual_finished());
    let replay = entry.end(std::sync::Arc::clone(&fixture.state));
    assert!(std::sync::Arc::ptr_eq(&recovered, &replay));
    assert_eq!(
        replay
            .wait(Instant::now() + Duration::from_secs(1))
            .await
            .expect("same receipt")
            .confirmation_id,
        receipt.confirmation_id
    );
    client
        .execute(
            "DROP TRIGGER fixture_source_assignment_failure",
            hiqlite::params![],
        )
        .await
        .expect("restore assignment");
    fixture.shutdown().await;
}
/// Run the owner's startup recovery until no Source binding is held.
pub(super) async fn recover_held_bindings(
    fixture: &RealSourceStartFixture,
    restarted: &crate::state::AppState,
    within: std::time::Duration,
) -> bool {
    assert!(
        restarted.cluster.ingress_boot_watch().is_some(),
        "without a watch the loop returns at once and proves nothing"
    );
    let shutdown = tokio_util::sync::CancellationToken::new();
    let recovery = tokio::spawn(super::superseded::reconcile_loop(
        restarted.clone(),
        shutdown.clone(),
    ));
    let settled = tokio::time::timeout(within, async {
        while fixture.held_source_bindings().await != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();
    shutdown.cancel();
    recovery.await.expect("recovery owner joined");
    settled
}
/// The process died after its claim committed and before it assigned an
/// owner. No later process had an entry for it, so its slot was spent for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_owner_restart_releases_a_claim_no_owner_was_assigned() {
    Box::pin(unassigned_claim_across_restart(OrphanedClaim::Whole)).await;
}
/// The same claim after an older build's maintenance deleted its request row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_owner_restart_releases_an_unassigned_claim_without_its_request() {
    Box::pin(unassigned_claim_across_restart(
        OrphanedClaim::RequestDeleted,
    ))
    .await;
}
/// The same claim, made by a member that never came back and was removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_owner_removal_releases_a_claim_no_owner_was_assigned() {
    Box::pin(unassigned_claim_across_restart(OrphanedClaim::OwnerRemoved)).await;
}
#[derive(Clone, Copy, PartialEq)]
enum OrphanedClaim {
    Whole,
    RequestDeleted,
    OwnerRemoved,
}
async fn unassigned_claim_across_restart(case: OrphanedClaim) {
    let fixture = real_source_start_fixture().await;
    let client = fixture.selected.local_client().expect("actual voter");
    // Neither the assignment nor the live process's own cleanup commits:
    // what the Store holds is what a process that died there leaves.
    client.execute("CREATE TRIGGER fixture_source_assignment_failure BEFORE UPDATE OF dispatch_generation ON sharing_source_session_bindings WHEN NEW.dispatch_generation=1 BEGIN SELECT RAISE(ABORT,'fixture assignment unavailable'); END", hiqlite::params![]).await.expect("actual failed assignment");
    client.execute("CREATE TRIGGER fixture_source_g0_release_failure BEFORE UPDATE OF reservation_state ON sharing_source_session_bindings WHEN NEW.reservation_state='released' BEGIN SELECT RAISE(ABORT,'fixture release unavailable'); END", hiqlite::params![]).await.expect("actual failed cleanup");
    let start = |state: crate::state::AppState| {
        fixture_start(
            axum::extract::State(state),
            fixture.headers.clone(),
            axum::extract::Path((
                fixture.reference.item_id.as_str().to_owned(),
                fixture.reference.file_id.as_str().to_owned(),
            )),
            axum::body::Body::from(fixture.request.clone()),
        )
    };
    start((*fixture.state).clone())
        .await
        .expect_err("failed assignment");
    for trigger in [
        "DROP TRIGGER fixture_source_assignment_failure",
        "DROP TRIGGER fixture_source_g0_release_failure",
    ] {
        client
            .execute(trigger, hiqlite::params![])
            .await
            .expect("restore Store writes");
    }
    if case == OrphanedClaim::OwnerRemoved {
        client.execute("UPDATE sharing_ingress_custody SET custody_json=json_set(custody_json,'$.source_routing.owner_node_id','departed')", hiqlite::params![]).await.expect("another member's claim");
    }
    if case == OrphanedClaim::RequestDeleted {
        client
            .execute("DELETE FROM media_session_requests", hiqlite::params![])
            .await
            .expect("an older member's maintenance");
    }
    // The claiming process is still the published one: its claim stays. The
    // fixture's own State has no applied view, so its loop would never run.
    let mut live = (*fixture.state).clone();
    live.applied = fixture.selected.applied_view();
    live.replace_membership(fixture.selected.membership_manager());
    let membership = live.cluster.test_membership();
    membership.set_ingress_custody_boot(Some(live.sharing.accepted_drivers.boot_id()));
    membership
        .publish_ingress_custody_boot()
        .await
        .expect("the live process's own boot");
    assert!(
        !recover_held_bindings(&fixture, &live, std::time::Duration::from_secs(1)).await,
        "a live process keeps its own claim"
    );
    if case == OrphanedClaim::OwnerRemoved {
        // The loop is already waiting when the removal commits; the next
        // heartbeat wakes it.
        let removal = async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            // This member never joined, so its row skips the join guards.
            for label in ["principal", "catalogue", "purpose_keys"] {
                client
                    .execute(
                        format!("DROP TRIGGER cluster_sharing_{label}_node_insert_guard"),
                        hiqlite::params![],
                    )
                    .await
                    .expect("fixture member admission");
            }
            client.execute("INSERT INTO cluster_nodes(node_id,raft_id,raft_address,api_address,last_seen_at,removed_at) VALUES('departed',99,'departed:1','departed:2',1,2)", hiqlite::params![]).await.expect("removed member");
            for guard in plurx_core::cluster::membership::sharing_member_admission_guard_schema() {
                client
                    .execute(guard, hiqlite::params![])
                    .await
                    .expect("restore member admission");
            }
            let membership = live.cluster.test_membership();
            membership.heartbeat().await.expect("next heartbeat");
        };
        let (released, ()) = tokio::join!(
            recover_held_bindings(&fixture, &live, std::time::Duration::from_secs(8)),
            removal
        );
        assert!(released, "a remaining member releases the claim");
        fixture.shutdown().await;
        return;
    }
    let restarted = Box::pin(fixture.restarted_state()).await;
    assert!(
        recover_held_bindings(&fixture, &restarted, std::time::Duration::from_secs(8)).await,
        "the replacement process releases the claim"
    );
    // Released is final: the same request never starts again.
    start((*restarted).clone())
        .await
        .expect_err("a late Start of the released request");
    assert_eq!(fixture.held_source_bindings().await, 0);
    drop(restarted);
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_lost_start_end_uses_actual_assignment_without_inventing_session() {
    Box::pin(actual_lost_start_end()).await;
}
async fn actual_lost_start_end() {
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt;
    let fixture = real_source_start_fixture().await;
    let hold = fixture
        .state
        .transcode
        .test_hold_source_software_capacity()
        .expect("real SW4 admission held");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let path = format!(
        "/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let mut socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("initial TCP");
    let receiver = fixture.receiver_lines();
    let head=format!("POST {path} HTTP/1.1\r\nHost: fixture\r\nAuthorization: {}\r\nCinemaShare-Viewer: {}\r\n{receiver}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",fixture.headers["authorization"].to_str().expect("auth"),fixture.headers["cinemashare-viewer"].to_str().expect("viewer"),fixture.request.len());
    socket.write_all(head.as_bytes()).await.expect("head");
    socket
        .write_all(&fixture.request)
        .await
        .expect("full recipe");
    let entry = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entry = fixture
                .state
                .source_http_starts
                .entries
                .lock()
                .expect("entries")
                .first()
                .cloned();
            if let Some(entry) = entry {
                if entry.result.lock().expect("owner").is_some() {
                    break entry;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual assignment/actor owned");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual actor");
    assert!(entry.published.lock().expect("publication").is_none());
    drop(socket);
    fixture
        .state
        .store
        .revoke_share(fixture.grant, crate::state::clock_ms())
        .await
        .expect("revoke");
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
        .await
        .expect("off");
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("original");
    let request = recipe["session"]["request_id"].as_str().expect("request");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("cleanup client");
    let url = format!("http://{address}{path}/{request}/end");
    let body = fixture.request.clone();
    let headers = fixture.headers.clone();
    let first_client = client.clone();
    let first_url = url.clone();
    let first = tokio::spawn(async move {
        first_client
            .post(first_url)
            .headers(headers)
            .header("connection", "close")
            .body(body)
            .send()
            .await
            .expect("lost Start End")
            .bytes()
            .await
            .expect("receipt")
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while entry.ending.lock().expect("End").is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached End owned");
    // Drop the real occupied admission; the actor must prove its actual
    // admitted/reserved no-spawn retirement, never infer it from no response.
    drop(hold);
    let receipt = tokio::time::timeout(Duration::from_secs(15), first)
        .await
        .expect("actual no-spawn settlement")
        .expect("End task");
    let value: Value = serde_json::from_slice(&receipt).expect("closed receipt");
    assert_eq!(
        value["incarnation_id"],
        json!(owned.assignment.binding().incarnation_id())
    );
    assert!(value.get("session_id").is_none());
    assert!(value.get("control_epoch").is_none());
    assert_eq!(value["settled"], true);
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    assert!(
        fixture
            .state
            .store
            .media_session_route_by_incarnation(
                &owned.assignment.binding().incarnation_id().to_string()
            )
            .await
            .expect("route read")
            .is_none(),
        "actual never-published worker did not acquire a fake session"
    );
    assert_eq!(
        client
            .post(url)
            .headers(fixture.headers.clone())
            .header("connection", "close")
            .body(fixture.request.clone())
            .send()
            .await
            .expect("exact retry")
            .bytes()
            .await
            .expect("same receipt"),
        receipt
    );
    let _ = stop.send(());
    server.await.expect("server").expect("shutdown");
    drop((owned, client));
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_real_h1_h2_playlist_init_and_segment_echo_exact_lineage() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_real_encoded_h1_h2_playlist_init_and_segment() {
    Box::pin(actual_source_resource_delivery(SourceFixtureMode::Encoded)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_split_finite_serves_both_children() {
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter(concat!(
            "warn,hiqlite=error,plurxd::vodserve=info,plurxd::copyrange=info,",
            "plurxd_media_core::vodserve=info,plurxd_media_core::copyrange=info",
        ))
        .try_init();
    Box::pin(actual_source_split_delivery(
        SourceFixtureMode::SplitEncoded,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_growing_split_reads_a_committed_pair() {
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter(concat!(
            "warn,hiqlite=error,plurxd::vodserve=info,plurxd::copyrange=info,",
            "plurxd_media_core::vodserve=info,plurxd_media_core::copyrange=info",
        ))
        .try_init();
    Box::pin(actual_source_split_delivery(
        SourceFixtureMode::RangeSplitCopy,
    ))
    .await;
}

async fn actual_source_split_delivery(mode: SourceFixtureMode) {
    let fixture = real_source_start_fixture_with(mode, None).await;
    let start = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect("publish exact Source pair");
    let bytes = axum::body::to_bytes(start.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Source Start");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("Receiver accepts Source Start");
    assert!(decoded.response().playlist_url.ends_with("/master.m3u8"));
    let mut request: Value = serde_json::from_slice(&fixture.request).expect("request");
    let id = request["session"]["request_id"]
        .as_str()
        .expect("request ID")
        .to_owned();
    request["incarnation_id"] = json!(decoded.incarnation_id());
    request["session_id"] = json!(decoded.response().session_id);
    request["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let url = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions/{id}/resources",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str(),
    );
    let get = |resource: String| {
        let mut request = request.clone();
        request["resource"] = json!(resource);
        let headers = fixture.headers.clone();
        let url = &url;
        async move {
            let response = actual_resource_request(
                address,
                true,
                url,
                headers,
                serde_json::to_vec(&request).expect("resource request"),
            )
            .await;
            let status = response.status();
            let mime = response.headers().get("content-type").cloned();
            let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .expect("body");
            assert_eq!(
                status,
                StatusCode::OK,
                "{mode:?}: {resource}: {}",
                String::from_utf8_lossy(&body)
            );
            (mime, body)
        }
    };
    let (_, master) = get("master.m3u8".into()).await;
    let master = std::str::from_utf8(&master).expect("split master");
    let mut growing_counts = Vec::new();
    for role in ["video", "audio"] {
        let marker = format!("{role}/");
        let rest = master
            .split_once(&marker)
            .unwrap_or_else(|| panic!("{mode:?}: {master}"))
            .1;
        let id = &rest[..rest.find('/').expect("rendition")];
        let (_, playlist) = get(format!("{role}/{id}/index.m3u8")).await;
        let playlist = if matches!(mode, SourceFixtureMode::RangeSplitCopy) {
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                let mut playlist = playlist;
                while !playlist.ends_with(b"#EXT-X-ENDLIST\n") {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    playlist = get(format!("{role}/{id}/index.m3u8")).await.1;
                }
                playlist
            })
            .await
            .expect("range playlists close after the final verified audio flush")
        } else {
            playlist
        };
        let playlist = std::str::from_utf8(&playlist).expect("split child");
        let init = playlist
            .lines()
            .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\""))
            .and_then(|line| line.strip_suffix('"'))
            .expect("child init");
        let segment = playlist
            .lines()
            .find(|line| line.starts_with("segment/"))
            .expect("child segment");
        if matches!(mode, SourceFixtureMode::RangeSplitCopy) {
            let count = playlist
                .lines()
                .filter(|line| line.starts_with("segment/"))
                .count();
            growing_counts.push(count);
            if role == "audio" {
                let last = playlist
                    .lines()
                    .rfind(|line| line.starts_with("segment/"))
                    .expect("audio tail");
                assert!(!get(format!("{role}/{id}/{last}")).await.1.is_empty());
            }
        }
        for child in [init, segment] {
            let (mime, bytes) = get(format!("{role}/{id}/{child}")).await;
            assert!(!bytes.is_empty(), "{role} child object");
            let mime = mime.expect("typed child MIME");
            assert!(mime.to_str().expect("MIME text").starts_with(role));
        }
    }
    if let [video, audio] = growing_counts.as_slice() {
        assert_eq!(
            *audio,
            video + 1,
            "the audio-only tail must never advertise a video object"
        );
    }
    let _ = stop.send(());
    server.await.expect("server").expect("shutdown");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_native_copy_h1_h2_vtt_and_held_body_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::RangeNativeCopy,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_native_encoded_h1_h2_vtt_and_held_body_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::NativeEncoded,
    ))
    .await;
}
/// Whether this machine's FFmpeg can burn text at all. Linux never asks, so CI
/// cannot skip the test. A Mac burn names Fontconfig through `font_provider`,
/// which only the packaged FFmpeg's `subtitles` filter has: Homebrew's builds
/// lack the option or the whole filter, and the server rightly refuses them.
async fn ffmpeg_can_burn_text() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let help = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-hide_banner", "-h", "filter=subtitles"])
        .output()
        .await
        .expect("query the FFmpeg subtitles filter");
    // A build without the filter still exits 0; anything else is a broken one.
    assert!(help.status.success(), "FFmpeg could not describe a filter");
    String::from_utf8_lossy(&help.stdout).contains("font_provider")
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_burned_text_h1_h2_and_confirmed_end() {
    if !ffmpeg_can_burn_text().await {
        eprintln!(
            "skipping sharing_source_http_burned_text_h1_h2_and_confirmed_end: `{}` cannot \
             burn text on macOS; use the packaged build (PLURX_FFMPEG, PLURX_FFPROBE) with its \
             own fc-list and fc-conflist first in PATH, FONTCONFIG_FILE naming its \
             fontconfig/fonts.conf and FONTCONFIG_PATH naming its fontconfig directory",
            crate::ffmpeg::ffmpeg_bin()
        );
        return;
    }
    Box::pin(actual_source_resource_delivery(SourceFixtureMode::BurnText)).await;
}
/// A probe's children run in turn and together can outlive the five-second
/// member observation the probe began with: a loaded node, or a title whose
/// subtitles take seconds to extract. The burn must still start, on an
/// observation made for the child being spawned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_burned_text_start_outlives_one_member_observation() {
    Box::pin(burned_text_start_past_one_member_observation(false)).await;
}
/// The observation made for a late child is a real one: sharing turned off
/// while the child waited still stops it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_burned_text_start_past_one_observation_refuses_sharing_off() {
    Box::pin(burned_text_start_past_one_member_observation(true)).await;
}
async fn burned_text_start_past_one_member_observation(sharing_off: bool) {
    use std::time::Duration;
    if !ffmpeg_can_burn_text().await {
        eprintln!(
            "skipping: `{}` cannot burn text",
            crate::ffmpeg::ffmpeg_bin()
        );
        return;
    }
    let fixture = real_source_start_fixture_with(SourceFixtureMode::BurnText, None).await;
    let hooks = std::sync::Arc::clone(&fixture.state.transcode);
    let hooks = hooks.source_probe_hooks_for_test();
    let mut pause = hooks.pause_before_spawn();
    let state = (*fixture.state).clone();
    let headers = fixture.headers.clone();
    let reference = fixture.reference.clone();
    let request = fixture.request.clone();
    let starting = tokio::spawn(async move {
        fixture_start(
            axum::extract::State(state),
            headers,
            axum::extract::Path((
                reference.item_id.as_str().to_owned(),
                reference.file_id.as_str().to_owned(),
            )),
            axum::body::Body::from(request),
        )
        .await
    });
    // The reporter, the held read, the filter listing, the sidecar, and the
    // encoder's version and dependencies come first; hold the font listing.
    for _ in 0..6 {
        let held = pause.reached().await;
        let next = hooks.pause_before_spawn();
        held.release();
        pause = next;
    }
    let held = pause.reached().await;
    // The probe's proof precedes this rendezvous. The Store judges its age by
    // the wall clock, so only real time past the 5,000 ms limit expires it.
    let expired_after_ms = crate::state::clock_ms() + 5_000;
    while crate::state::clock_ms() <= expired_after_ms {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let earlier_child = hooks.spawned_pid();
    assert!(earlier_child > 0, "the earlier probe children ran");
    if sharing_off {
        fixture
            .state
            .store
            .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
            .await
            .expect("sharing off while the child waits");
    }
    assert!(held.is_held(), "the child waited out the observation");
    held.release();
    let started = starting.await.expect("actual burned Start task");
    if sharing_off {
        assert!(started.is_err(), "a revoked start is refused");
        assert_eq!(
            hooks.spawned_pid(),
            earlier_child,
            "no child spawns once sharing is off"
        );
    } else {
        let response = started.expect("each probe child spawns under a current member observation");
        assert_eq!(response.status(), StatusCode::OK);
    }
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_burned_bitmap_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::BurnBitmap,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_hdr10_to_sdr_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(SourceFixtureMode::Hdr10Sdr)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_hdr10_preserved_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(SourceFixtureMode::Hdr10)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_dolby_vision_preserved_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionPreserved,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_dolby_vision_unaffirmed_receiver_gets_the_hdr10_base_h1_h2_and_confirmed_end(
) {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionUnaffirmed,
    ))
    .await;
}
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_offers_a_processed_upgrade_only_to_an_affirming_receiver() {
    use super::receiver_presentation::{
        PROCESSED_UPGRADE_RECEIVER_HEADER, PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
    };

    let fixture =
        real_source_start_fixture_with(SourceFixtureMode::DolbyVisionUnaffirmed, None).await;
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::DV_HDR_PROCESSING, "true")
        .await
        .expect("enable Source HDR processing");
    // Both Starts copy, and a playing copy keeps its CPU admission.
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("CPU budget for two copies");

    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("DV8 recipe");
    recipe["session"]["preserve_dolby_vision"] = json!(false);
    recipe["session"]["caps"] = json!({
        "v": 2,
        "video": [
            {"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"]},
            {"codec":"h264","max_height":2160,"present":["sdr"]}
        ],
        "audio":["aac"],
        "containers":["mp4"],
        "transports":["hls","progressive","hls-bounded-range-v1"],
        "hls_hevc_sample_entries":["hvc1"],
        "display":{"hdr":true}
    });
    assert!(recipe["session"].get("processed_upgrade").is_none());

    let mut ordinary = recipe.clone();
    ordinary["session"]["request_id"] = json!(Uuid::new_v4());
    ordinary["session"]["playback_id"] = json!("ordinary-processed-upgrade-ask");
    let ordinary = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(serde_json::to_vec(&ordinary).expect("ordinary recipe")),
    )
    .await
    .expect("ordinary Source Start");
    assert_eq!(ordinary.status(), StatusCode::OK);
    let ordinary_bytes = axum::body::to_bytes(ordinary.into_body(), 4 * 1024 * 1024)
        .await
        .expect("ordinary Start body");
    let ordinary = super::super::decode_source_start_response(&ordinary_bytes, &fixture.reference)
        .expect("ordinary Start DTO");
    assert_eq!(ordinary.response().processed_upgrade, None);
    assert_eq!(
        ordinary.response().delivered_dynamic_range.as_deref(),
        Some("hdr10"),
        "the ordinary source output remains its compatible HDR10 base"
    );
    assert_eq!(ordinary.response().delivered_dolby_vision_profile, None);
    assert_eq!(
        fixture.active_source_sessions().await,
        1,
        "the ordinary Source session remains active during successor admission"
    );

    let mut affirmed_headers = fixture.headers.clone();
    affirmed_headers.insert(
        PROCESSED_UPGRADE_RECEIVER_HEADER,
        PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE
            .parse()
            .expect("processed-upgrade affirmation header"),
    );
    let mut affirmed = recipe;
    affirmed["session"]["request_id"] = json!(Uuid::new_v4());
    affirmed["session"]["playback_id"] = json!("affirmed-processed-upgrade-ask");
    let response = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        affirmed_headers,
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(serde_json::to_vec(&affirmed).expect("affirmed recipe")),
    )
    .await
    .unwrap_or_else(|error| {
        let request_id = affirmed["session"]["request_id"]
            .as_str()
            .expect("affirmed request ID");
        let registry = &fixture.state.source_http_starts;
        let entries = registry.entries.lock().expect("Source Start registry");
        let settled = registry
            .settled
            .lock()
            .expect("settled Source Start registry");
        let stage = entries
            .iter()
            .chain(settled.iter())
            .find(|entry| entry.identity.request_id.to_string() == request_id)
            .map(|entry| {
                let stage = entry.task.stage.lock().expect("affirmed Start stage");
                match &*stage {
                    SourceStartTaskStage::Registered => "registered".to_owned(),
                    SourceStartTaskStage::ReadingIntent { .. } => "reading_intent".to_owned(),
                    SourceStartTaskStage::IntentReady { .. } => "intent_ready".to_owned(),
                    SourceStartTaskStage::Claiming { .. } => "claiming".to_owned(),
                    SourceStartTaskStage::Unclaimed { .. } => "claim_refused".to_owned(),
                    SourceStartTaskStage::Acquired(_) => "acquired".to_owned(),
                    SourceStartTaskStage::Assigning(_) => "assigning".to_owned(),
                    SourceStartTaskStage::Assigned(_) => "assigned".to_owned(),
                    SourceStartTaskStage::Activating(_) => "activating".to_owned(),
                    SourceStartTaskStage::InvokingFactory(_) => "invoking_factory".to_owned(),
                    SourceStartTaskStage::FactoryRefused(receipt) => {
                        format!("factory_refused:{:?}", receipt.reason())
                    }
                }
            })
            .unwrap_or_else(|| "unregistered".to_owned());
        panic!("affirmed Source Start: {error:?}; retained stage={stage}");
    });
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("affirmed Start body");
    let affirmed = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("affirmed Start DTO");
    assert_eq!(
        affirmed.response().processed_upgrade.as_deref(),
        Some("offered"),
        "the exact authenticated header offers a successor without changing this Start; delivered_range={:?}; delivered_profile={:?}; plan_notes={:?}",
        affirmed.response().delivered_dynamic_range,
        affirmed.response().delivered_dolby_vision_profile,
        affirmed.response().plan_notes
    );
    assert_eq!(
        affirmed.response().delivered_dynamic_range.as_deref(),
        Some("hdr10")
    );
    assert_eq!(affirmed.response().delivered_dolby_vision_profile, None);

    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_dolby_vision_stripped_h1_h2_and_confirmed_end() {
    if !crate::ffmpeg::has_dovi_rpu().await {
        eprintln!("SKIP: this FFmpeg has no dovi_rpu bitstream filter to strip with");
        return;
    }
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionStripped,
    ))
    .await;
}
/// A claim the Store answers "unavailable" wrote no binding. Its Start is
/// refused, and the receiver's cleanup End must then settle: nothing durable
/// is owed, so there is no row for a release to find. Before this, End
/// answered 503 for ever and the entry held one of the registry's eight
/// slots until the node restarted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_refused_claim_settles_end_and_frees_its_registry_slot() {
    refused_claim_settles_end_and_frees_its_registry_slot(false).await;
}

/// AC-7 on a direct Start: a receiver that affirms `stage-v1` is told the
/// Start task's stage for a refusal before any assignment (`claim_refused`),
/// with the same code and status as one that does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_refusal_before_assignment_names_its_stage_for_an_affirming_receiver() {
    refused_claim_settles_end_and_frees_its_registry_slot(true).await;
}

async fn refused_claim_settles_end_and_frees_its_registry_slot(affirm_stage: bool) {
    let mut fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    if affirm_stage {
        fixture.headers.insert(
            super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER,
            super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE
                .parse()
                .expect("affirmation header"),
        );
    }
    let pause = fixture
        .state
        .source_http_starts
        .preparation_finished_pause
        .arm("Source preparation finished before a refused claim");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let sessions = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let (url, headers, body) = (
        sessions.clone(),
        fixture.headers.clone(),
        fixture.request.clone(),
    );
    let starting =
        tokio::spawn(
            async move { actual_resource_request(address, true, &url, headers, body).await },
        );
    let held = pause.reached().await;
    // Preparation passed with sharing on. The claim's own guard reads the
    // switch again in its transaction and now refuses, writing nothing.
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "0")
        .await
        .expect("sharing switched off before the claim");
    held.release();
    let response = starting.await.expect("refused Start task");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("refusal body");
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let refusal: Value = serde_json::from_slice(&bytes).expect("typed refusal");
    assert_eq!(refusal["code"], "sharing_start_unavailable");
    let keys: Vec<_> = refusal
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    if affirm_stage {
        assert_eq!(keys, ["code", "message", "stage"], "{refusal}");
        assert_eq!(refusal["stage"], "claim_refused", "{refusal}");
    } else {
        // AC-7: without `stage-v1` the body is exactly what an older
        // receiver's strict decoder reads.
        assert_eq!(keys, ["code", "message"], "{refusal}");
    }
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "1")
        .await
        .expect("sharing switched back on");
    assert_eq!(fixture.active_source_sessions().await, 0);
    assert_eq!(
        fixture.state.source_http_starts.live_entries(),
        0,
        "a claim that wrote nothing holds no registry slot"
    );
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"].as_str().expect("request");
    for _ in 0..2 {
        // The receiver's cleanup End, and its exact replay.
        let response = actual_resource_request(
            address,
            true,
            &format!("{sessions}/{request}/end"),
            fixture.headers.clone(),
            fixture.request.clone(),
        )
        .await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
            .await
            .expect("End receipt");
        assert_eq!(
            status,
            StatusCode::OK,
            "End after a refused claim: {}",
            String::from_utf8_lossy(&bytes)
        );
        let receipt: Value = serde_json::from_slice(&bytes).expect("End receipt");
        assert_eq!(receipt["settled"], json!(true));
        assert_eq!(receipt["state"], json!("settled"));
        assert!(receipt.get("session_id").is_none());
    }
    assert_eq!(fixture.state.source_http_starts.live_entries(), 0);
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
}
/// A receiver records its dispatch before the first Start byte, so it owes an
/// End even when the Source never admitted that Start and then restarted. No
/// entry, pin or durable row names the request; a Source answered every such End 503
/// and the receiver repeated it for good (2026-12-30). It now settles, with one
/// receipt for every replay.
///
/// The Start in flight at that moment is the race the 503 stood for: the End
/// commits first here, so that Start is refused, writes nothing, and gives its
/// registry slot back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_end_of_a_never_admitted_start_settles_and_fences_it() {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let pause = fixture
        .state
        .source_http_starts
        .preparation_finished_pause
        .arm("Source preparation finished before its End");
    let serve = |state: crate::state::AppState| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(crate::serve_http(
            listener,
            super::super::sharing::peer_router(state),
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        (address, stop, server)
    };
    let sessions = |address: std::net::SocketAddr| {
        format!(
            "http://{address}/sharing/v1/items/{}/files/{}/sessions",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        )
    };
    let (old, old_stop, old_server) = Box::pin(serve((*fixture.state).clone())).await;
    let (url, headers, body) = (
        sessions(old),
        fixture.headers.clone(),
        fixture.request.clone(),
    );
    let starting =
        tokio::spawn(async move { actual_resource_request(old, true, &url, headers, body).await });
    let held = pause.reached().await;
    // Same Store, new process: it retains nothing about the Start.
    let restarted = Box::pin(fixture.restarted_state()).await;
    let (address, stop, server) = Box::pin(serve((*restarted).clone())).await;
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"].as_str().expect("request");
    let mut receipts = Vec::new();
    for _ in 0..2 {
        let response = actual_resource_request(
            address,
            true,
            &format!("{}/{request}/end", sessions(address)),
            fixture.headers.clone(),
            fixture.request.clone(),
        )
        .await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
            .await
            .expect("End body");
        assert_eq!(
            status,
            StatusCode::OK,
            "End of a never admitted Start: {}",
            String::from_utf8_lossy(&bytes)
        );
        receipts.push(serde_json::from_slice::<Value>(&bytes).expect("End receipt"));
    }
    assert_eq!(receipts[0], receipts[1], "a replay keeps its receipt");
    let receipt = &receipts[0];
    assert_eq!(receipt["settled"], json!(true));
    assert_eq!(receipt["state"], json!("settled"));
    assert_eq!(receipt["reference"], json!(fixture.reference));
    assert_eq!(receipt["request_id"], json!(request));
    assert!(receipt.get("session_id").is_none());
    held.release();
    let late = starting.await.expect("late Start task");
    assert_eq!(late.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.held_source_bindings().await, 0);
    assert_eq!(fixture.active_source_sessions().await, 0);
    assert_eq!(
        fixture.state.source_http_starts.live_entries(),
        0,
        "the fenced Start owes no release and holds no registry slot"
    );
    let _ = stop.send(());
    let _ = server.await;
    let _ = old_stop.send(());
    let _ = old_server.await;
    drop(restarted);
    fixture.shutdown().await;
}
/// One End over an accepted connection of `state`, as a receiver sends it.
async fn end_once(
    fixture: &RealSourceStartFixture,
    state: &crate::state::AppState,
    body: &[u8],
) -> (StatusCode, Value) {
    let recipe: Value = serde_json::from_slice(body).expect("recipe");
    let request = recipe["session"]["request_id"].as_str().expect("request");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router(state.clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let response = actual_resource_request(
        address,
        true,
        &format!(
            "http://{address}/sharing/v1/items/{}/files/{}/sessions/{request}/end",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        ),
        fixture.headers.clone(),
        body.to_vec(),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("End body");
    let _ = stop.send(());
    let _ = server.await;
    (status, serde_json::from_slice(&bytes).expect("End JSON"))
}
/// The process that refused a Start before its claim is still running when the
/// End arrives. Its entry owns nothing, and it must not say so from memory:
/// the Store's fence settles the End, with the receipt any other process gives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_end_of_a_start_refused_before_its_claim_settles_in_the_same_process() {
    use axum::response::IntoResponse;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    recipe["session"]["caps"]["transports"]
        .as_array_mut()
        .expect("fixture transports")
        .retain(|transport| transport != "hls-bounded-range-v1");
    let body = serde_json::to_vec(&recipe).expect("recipe bytes");
    let refused = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(body.clone()),
    )
    .await
    .expect_err("refused before its claim")
    .into_response();
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("Source HTTP starts")
        .first()
        .cloned()
        .expect("retained refusal");
    assert!(entry.failed_before_claim());
    let owner = entry
        .end(std::sync::Arc::clone(&fixture.state))
        .wait(std::time::Instant::now() + std::time::Duration::from_secs(5))
        .await
        .expect("the entry's own End, as a forwarding ingress asks for it");
    let owner = serde_json::to_value(owner).expect("receipt JSON");
    assert_eq!(owner["settled"], json!(true));
    let (status, receipt) = end_once(&fixture, &fixture.state, &body).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt, owner);
    let restarted = Box::pin(fixture.restarted_state()).await;
    let (status, receipt) = end_once(&fixture, &restarted, &body).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt, owner, "one receipt on every process");
    assert_eq!(fixture.held_source_bindings().await, 0);
    drop(restarted);
    fixture.shutdown().await;
}
/// An ingress pins a forwarded Start's candidate before it is sent. When that
/// candidate's process is gone, or holds nothing for the request, the pin
/// leads nowhere: the End settles from the Store and gives the pin back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_end_outlives_the_candidate_its_start_was_pinned_to() {
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let state = &fixture.state;
    let headers: SourceHeaders = fixture.headers.clone().into();
    let (hash, grant) = current_reference(state, &headers, &fixture.reference)
        .await
        .expect("current grant");
    let viewer = viewer_hash(&headers).expect("viewer");
    let principal = plurx_core::playback_principal::PlaybackPrincipal::sharing(grant, &viewer)
        .expect("principal");
    let own_boot = state.sharing.accepted_drivers.boot_id();
    let parse = |body: &[u8]| {
        parse_start_request(
            body,
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str(),
        )
        .expect("start")
    };
    let another_request = || {
        let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
        recipe["session"]["request_id"] = json!(Uuid::new_v4());
        serde_json::to_vec(&recipe).expect("recipe bytes")
    };
    for (node, boot) in [
        (state.node_id.clone(), Uuid::new_v4()),
        ("removed-member".to_owned(), Uuid::new_v4()),
        (state.node_id.clone(), own_boot),
    ] {
        let body = another_request();
        let input = parse(&body);
        let forwarding = &state.source_http_starts.forwarding;
        forwarding.pin_fixture(
            forwarding::FreshAuthority {
                credential_hash: hash.clone(),
                principal: principal.clone(),
                candidate_node_id: node.clone(),
                expected_registry_boot: Some(boot),
                reference: input.reference.clone(),
                request_id: input.request_id,
            },
            &input.canonical_recipe,
        );
        let pinned = || {
            forwarding
                .pinned_recipe(&hash, &viewer, &input)
                .expect("pin lookup")
                .is_some()
        };
        assert!(pinned());
        let (status, receipt) = end_once(&fixture, state, &body).await;
        assert_eq!(status, StatusCode::OK, "{node}: {receipt}");
        assert_eq!(receipt["settled"], json!(true));
        assert!(!pinned(), "the settled request keeps no pin");
    }
    // The same End forwarded to a live candidate its Start never reached.
    let body = another_request();
    let input = parse(&body);
    let response = ingress::execute_forward_unassigned_cleanup(
        state,
        &forwarding::FreshAuthority {
            credential_hash: hash.clone(),
            principal,
            candidate_node_id: state.node_id.clone(),
            expected_registry_boot: Some(own_boot),
            reference: input.reference.clone(),
            request_id: input.request_id,
        },
        &forwarding::ForwardIngress {
            node_id: "ingress".into(),
            driver: crate::sharing_connection_custody::AcceptedDriverId {
                boot_id: Uuid::new_v4(),
                connection_id: Uuid::new_v4(),
                driver_sequence: 1,
            },
            registration_sequence: None,
        },
        &format!(
            "/sharing/v1/items/{}/files/{}/sessions/{}/end",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str(),
            input.request_id
        ),
        &body,
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .await;
    let Ok(response) = response else {
        panic!("the candidate settles the End of a Start it never saw")
    };
    assert_eq!(response.status(), StatusCode::OK);
    fixture.shutdown().await;
}
/// The production web shape on one node: range caps through a receiver that
/// affirms ranges, Dolby Vision relay and processed upgrades. The Source runs
/// its growing copy owner, and Start, the receiver's confirming Status, the
/// session playlist and End all answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_range_copy_start_status_playlist_and_end() {
    Box::pin(actual_source_range_delivery(SourceFixtureMode::RangeCopy)).await;
}
/// The same for a title with text subtitles, started with native subtitles.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_range_native_copy_start_status_playlist_and_end() {
    Box::pin(actual_source_range_delivery(
        SourceFixtureMode::RangeNativeCopy,
    ))
    .await;
}
/// A scanned remux's shape: Matroska with an E-AC-3 5.1 track.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_range_audio_copy_start_status_playlist_and_end() {
    Box::pin(actual_source_range_delivery(
        SourceFixtureMode::RangeAudioCopy,
    ))
    .await;
}
/// A scanned Dolby Vision Profile 7 remux with TrueHD audio, started without
/// an `aac` ask by caps that name no audio sinks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_range_dolby_vision_converted_start_status_playlist_and_end() {
    Box::pin(actual_source_range_delivery(
        SourceFixtureMode::RangeDolbyVisionConverted,
    ))
    .await;
}
/// Production 2026-11-22 (M6 file 6751): a 3840x2160 Dolby Vision Profile 7
/// remux started Auto by a client enumerating Profile 8 resolves a rung under
/// this node's Dolby Vision transcode ceiling and is still a Profile 8.1 Copy.
/// A head that matches the scan must pass `growing.copy_head_caps`; comparing
/// it with the resolved rung refused every such shared Start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_auto_profile7_copy_head_is_judged_by_the_source_not_the_rung() {
    use super::super::hls::{prepare_source_playback, CreateSession};
    let fixture =
        real_source_start_fixture_with(SourceFixtureMode::RangeDolbyVisionScanned4k, None).await;
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let session = recipe["session"].as_object_mut().expect("session");
    session.remove("height");
    session.insert("quality_auto".into(), json!(true));
    let body: CreateSession =
        serde_json::from_value(recipe["session"].clone()).expect("complete session");
    let prepared = Box::pin(prepare_source_playback(
        &fixture.state,
        &fixture.headers,
        fixture.reference.clone(),
        body,
    ))
    .await
    .expect("Auto Profile 7 Source preparation");
    assert!(
        matches!(
            prepared.request().kind,
            crate::transcode::SessionKind::Copy {
                preserve_dolby_vision: true,
                convert_dolby_vision: true,
                ..
            }
        ),
        "still a Profile 8.1 copy: {:?}",
        prepared.request().kind
    );
    assert!(
        prepared.resolved_height() < 2160,
        "Auto resolved {} under the Dolby Vision ceiling",
        prepared.resolved_height()
    );
    // The converted head as the real title's copy writes it.
    let head = plurx_core::fmp4::CopyVideoSampleEntryFacts {
        codec: plurx_core::fmp4::VideoCodec::Hevc,
        sample_entry: *b"hvc1",
        width: 3840,
        height: 2160,
        profile_idc: 2,
        avc_profile_compatibility: None,
        level_idc: 153,
        bit_depth: 10,
        chroma_format_idc: 1,
        color: Some((9, 16, 9, false)),
        dolby_vision_config: true,
    };
    prepared
        .validate_copy_head_facts_for_test(&head)
        .expect("a head matching the scan passes whatever rung Auto resolved");
    let mut smaller = head.clone();
    smaller.height = 1080;
    assert!(
        prepared
            .validate_copy_head_facts_for_test(&smaller)
            .is_err(),
        "a head that differs from the scan still refuses"
    );
    fixture.shutdown().await;
}

/// File 3122's shape (H.264 SDR, E-AC-3 5.1, two SubRip tracks, one SDH)
/// started by the web player's real caps with `aac` asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_range_web_native_audio_copy_start_status_playlist_and_end() {
    Box::pin(actual_source_range_delivery(
        SourceFixtureMode::RangeWebNativeAudioCopy,
    ))
    .await;
}
/// A copy is only ever a bounded view. A Start that does not ask for one is
/// refused by name before it claims anything or reads any media.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_refuses_a_copy_that_asks_for_no_bounded_view() {
    use axum::response::IntoResponse;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    recipe["session"]["caps"]["transports"]
        .as_array_mut()
        .expect("fixture transports")
        .retain(|transport| transport != "hls-bounded-range-v1");
    let refused = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(serde_json::to_vec(&recipe).expect("recipe bytes")),
    )
    .await
    .expect_err("a copy with no bounded view is refused")
    .into_response();
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = axum::body::to_bytes(refused.into_body(), 128 * 1024)
        .await
        .expect("refusal body");
    let body: Value = serde_json::from_slice(&bytes).expect("refusal JSON");
    assert_eq!(body["code"], "sharing_start_unsupported", "{body}");
    assert_eq!(fixture.active_source_sessions().await, 0);
    assert_eq!(fixture.state.transcode.source_worker_count(), 0);
    let entries = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("Source HTTP starts")
        .clone();
    assert!(
        entries.iter().all(|entry| entry.actual_finished()),
        "a refused Start leaves nothing to clean up"
    );
    fixture.shutdown().await;
}
/// One resource of the range session, named relative to `base`'s resource.
async fn actual_range_resource(
    address: std::net::SocketAddr,
    operation: &str,
    fixture: &RealSourceStartFixture,
    base: &Value,
    uri: &str,
) -> (Value, axum::body::Bytes) {
    let mut request = base.clone();
    request["resource"] = json!(base["resource"]
        .as_str()
        .expect("base resource")
        .rsplit_once('/')
        .map_or_else(|| uri.to_owned(), |(dir, _)| format!("{dir}/{uri}")));
    let response = actual_resource_request(
        address,
        true,
        &format!("{operation}/resources"),
        fixture.headers.clone(),
        serde_json::to_vec(&request).expect("resource body"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "range resource {uri}");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("resource bytes");
    (request, bytes)
}

/// The served initialization segment the range playlist names (through its
/// first variant when it is a multivariant playlist), parsed.
async fn actual_range_init(
    address: std::net::SocketAddr,
    operation: &str,
    fixture: &RealSourceStartFixture,
    playlist: &Value,
    playlist_bytes: &[u8],
) -> plurx_core::fmp4::Init {
    let mut base = playlist.clone();
    let mut text = std::str::from_utf8(playlist_bytes)
        .expect("playlist text")
        .to_owned();
    if text.contains("#EXT-X-STREAM-INF") {
        let variant = text
            .lines()
            .skip_while(|line| !line.starts_with("#EXT-X-STREAM-INF"))
            .nth(1)
            .expect("a variant follows its stream info")
            .to_owned();
        let (request, bytes) =
            actual_range_resource(address, operation, fixture, &base, &variant).await;
        base = request;
        text = String::from_utf8(bytes.to_vec()).expect("variant text");
    }
    let map = text
        .lines()
        .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\""))
        .and_then(|rest| rest.split('"').next())
        .expect("the range playlist names its initialization segment")
        .to_owned();
    let (_, bytes) = actual_range_resource(address, operation, fixture, &base, &map).await;
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&bytes);
    match reader.next_unit().expect("served init parses") {
        Some(plurx_core::fmp4::Unit::Init(init)) => init,
        _ => panic!("the range init is an initialization segment"),
    }
}

/// A publication the ingress admission refused for now is answered as the
/// typed retry; one it refused outright keeps its old plain answer.
#[test]
fn publication_refusals_answer_by_their_persistence() {
    use crate::transcode::source_actor::RefusalPersistence;
    match ApiError::from(super::ingress::PublicationRefusal(
        RefusalPersistence::Transient,
    )) {
        ApiError::TypedRetry {
            status,
            code,
            retry_after_seconds,
            ..
        } => {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(code, crate::sharing_client::SOURCE_LIVE_RETRY_CODE);
            assert!(retry_after_seconds > 0);
        }
        other => panic!("a transient publication refusal retries: {other:?}"),
    }
    assert!(!matches!(
        ApiError::from(super::ingress::PublicationRefusal(
            RefusalPersistence::Terminal
        )),
        ApiError::TypedRetry { .. }
    ));
}
/// Production 2026-11-22 (M6 file 6751): a live growing copy's Status was
/// refused once and answered with the terminal-only projection, so the
/// receiver retired a healthy session and Safari froze when its buffer ran
/// out. A refusal that passes on its own (here, the actor's open-body limit)
/// must be answered as a retry the receiver keeps the session through, on
/// Status and on resources alike, and the next Status must succeed; a dead
/// producer must still end the session, in the projection an older receiver
/// already reads as the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_live_refusals_retry_while_they_pass_and_end_only_when_the_copy_does() {
    use crate::transcode::source_actor::GROWING_LEASE_TIMEOUT_MS_FOR_TEST;
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let sessions = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let response = actual_resource_request(
        address,
        true,
        &sessions,
        fixture.headers.clone(),
        fixture.request.clone(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "range Start");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Start envelope");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict Source envelope");
    assert!(!decoded.response().vod, "a growing copy");
    assert_eq!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .lease_timeout_ms,
        GROWING_LEASE_TIMEOUT_MS_FOR_TEST
    );
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    recipe["incarnation_id"] = json!(decoded.incarnation_id());
    recipe["session_id"] = json!(decoded.response().session_id);
    recipe["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    let operation = format!("{sessions}/{request}");
    let status = || {
        let body = serde_json::to_vec(&recipe).expect("status body");
        let headers = fixture.headers.clone();
        let url = format!("{operation}/status");
        async move { actual_resource_request(address, true, &url, headers, body).await }
    };
    let mut playlist = recipe.clone();
    playlist["resource"] = json!(decoded
        .response()
        .playlist_url
        .strip_prefix(&format!("/api/v1/hls/{}/", decoded.response().session_id))
        .expect("session playlist"));
    let resource = || {
        let body = serde_json::to_vec(&playlist).expect("resource body");
        let headers = fixture.headers.clone();
        let url = format!("{operation}/resources");
        async move { actual_resource_request(address, true, &url, headers, body).await }
    };
    assert_eq!(
        status().await.status(),
        StatusCode::OK,
        "Status of the live copy"
    );

    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("registry")
        .first()
        .cloned()
        .expect("actual entry");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual actor");
    // Fill the actor's open bodies, as 64 transfers still in flight do.
    let mut bodies = Vec::new();
    while let Ok((_, guard)) = owned
        .actor
        .open_start_response(Instant::now() + Duration::from_secs(5))
        .await
    {
        bodies.push(guard);
        assert!(bodies.len() <= 64, "the open-body limit holds");
    }
    assert!(
        !bodies.is_empty(),
        "the copy served bodies before its limit"
    );
    for (what, answer) in [("Status", status().await), ("playlist", resource().await)] {
        assert_eq!(
            answer.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{what} retries"
        );
        let retry = answer
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .cloned();
        assert!(retry.is_some(), "{what} names when to ask again");
        // What the receiver reads it as: the Source unavailable for now,
        // which its Status owner and resource relay both keep a session
        // through (`peer_failure` maps it to `PeerUnavailable`).
        assert!(matches!(
            crate::sharing_client::peer_status_refusal(answer.status(), retry.as_ref()),
            crate::sharing_client::PeerError::Unavailable
        ));
        let body = axum::body::to_bytes(answer.into_body(), 64 * 1024)
            .await
            .expect("retry body");
        let body: Value = serde_json::from_slice(&body).expect("typed retry");
        assert_eq!(body["code"], "sharing_source_retry", "{what}");
    }
    assert_eq!(
        owned.actor.settlement_status(),
        None,
        "the session is not retired"
    );
    drop(bodies);
    let answer = status().await;
    assert_eq!(answer.status(), StatusCode::OK, "the next Status succeeds");
    let body = axum::body::to_bytes(answer.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Status envelope");
    super::super::decode_source_start_response(&body, &fixture.reference)
        .expect("the live Start response again");

    // The producer dies. That is the session's end: the first Status after
    // it is terminal to the receiver, and the actor is retired, by that
    // Status or by its own loop waking on the dead copy first (either may
    // win); once the actor settles, Status answers the projection, which
    // every receiver's own parse refuses and ends its session over.
    owned
        .actor
        .growing_fixture()
        .expect("growing copy")
        .retire();
    let answer = status().await;
    let code = answer.status();
    let retry = answer
        .headers()
        .contains_key(axum::http::header::RETRY_AFTER);
    assert!(!retry, "a dead copy is never answered as a retry: {code}");
    assert!(
        owned.actor.retirement_requested_for_test(),
        "a dead copy's actor is retired"
    );
    tokio::time::timeout(
        Duration::from_secs(20),
        owned.actor.final_settlement_for_test(),
    )
    .await
    .expect("a dead copy's actor settles promptly")
    .expect("settled cleanly");
    let answer = status().await;
    assert_eq!(answer.status(), StatusCode::OK, "the terminal projection");
    assert!(!answer
        .headers()
        .contains_key(axum::http::header::RETRY_AFTER));
    let body = axum::body::to_bytes(answer.into_body(), 64 * 1024)
        .await
        .expect("terminal body");
    let projection: Value = serde_json::from_slice(&body).expect("terminal projection");
    assert!(projection.get("response").is_none(), "{projection}");
    for key in ["reference", "request_id", "incarnation_id", "state"] {
        assert!(projection.get(key).is_some(), "{key} in {projection}");
    }
    let session =
        crate::sharing_client::SourcePeerSession::new(fixture.reference.clone(), &fixture.request)
            .expect("receiver peer session");
    let known = crate::sharing_client::SourcePeerLineage::from_start(
        decoded.incarnation_id(),
        decoded.response(),
    )
    .expect("Source lineage");
    let parsed =
        crate::sharing_client::SourceStatusReceipt::parse_for_test(&body, &session, &known);
    // No receiver reads the projection as a live response: its Status parse
    // refuses the shape, and that refusal ends the receiver's session rather
    // than keeping it (`peer_failure` maps it to an affirmative refusal, never
    // to `PeerUnavailable`).
    let Err(error) = parsed else {
        panic!("the receiver read the terminal projection as a live Status");
    };
    assert!(
        matches!(error, crate::sharing_client::PeerError::InvalidResponse),
        "{error:?}"
    );
    assert!(matches!(
        crate::http::shared_receiver_playback::peer_failure(error),
        crate::http::shared_receiver_playback::ReceiverStartError::Refused(
            crate::http::shared_receiver_refusal::ReceiverStartReason::SourceAnswerInvalid
        )
    ));
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
}
/// A live Source session as a receiver holds it: the peer router serving
/// it, and the exact Status a receiver sends for it.
struct LiveSourceSession {
    direct: bool,
    address: std::net::SocketAddr,
    operation: String,
    status_body: Vec<u8>,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>,
}
impl LiveSourceSession {
    async fn start(fixture: &RealSourceStartFixture, direct: bool) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(crate::serve_http(
            listener,
            super::super::sharing::peer_router((*fixture.state).clone()),
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        let sessions = format!(
            "http://{address}/sharing/v1/items/{}/files/{}/sessions",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        );
        let response = actual_resource_request(
            address,
            true,
            &sessions,
            fixture.headers.clone(),
            fixture.request.clone(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "Start");
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("Start envelope");
        let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
        let request = recipe["session"]["request_id"]
            .as_str()
            .expect("request")
            .to_owned();
        if direct {
            let decoded = crate::http::sharing_direct_wire::DecodedSourceDirectStart::parse(
                &bytes,
                &fixture.reference,
            )
            .expect("strict direct Start");
            recipe["incarnation_id"] = json!(decoded.incarnation_id());
            recipe["session_id"] = json!(decoded.direct().session_id);
            recipe["control_epoch"] = json!(decoded.direct().control_epoch);
        } else {
            let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
                .expect("strict Source envelope");
            recipe["incarnation_id"] = json!(decoded.incarnation_id());
            recipe["session_id"] = json!(decoded.response().session_id);
            recipe["control_epoch"] = json!(
                decoded
                    .response()
                    .control
                    .as_ref()
                    .expect("control")
                    .control_epoch
            );
        }
        Self {
            direct,
            address,
            operation: format!("{sessions}/{request}"),
            status_body: serde_json::to_vec(&recipe).expect("status body"),
            stop,
            server,
        }
    }
    async fn status(&self, fixture: &RealSourceStartFixture) -> axum::response::Response {
        actual_resource_request(
            self.address,
            true,
            &format!("{}/status", self.operation),
            fixture.headers.clone(),
            self.status_body.clone(),
        )
        .await
    }
    /// A Status answered with the live session, not the terminal projection
    /// (which is a 200 as well).
    async fn assert_live(&self, fixture: &RealSourceStartFixture, what: &str) {
        let answer = self.status(fixture).await;
        assert_eq!(answer.status(), StatusCode::OK, "{what}");
        let body = axum::body::to_bytes(answer.into_body(), 4 * 1024 * 1024)
            .await
            .expect("Status envelope");
        let live = if self.direct {
            crate::http::sharing_direct_wire::DecodedSourceDirectStart::parse(
                &body,
                &fixture.reference,
            )
            .is_ok()
        } else {
            super::super::decode_source_start_response(&body, &fixture.reference).is_ok()
        };
        assert!(live, "{what}: {}", String::from_utf8_lossy(&body));
    }
    /// Whether the answer is the typed retry a receiver keeps its session
    /// through.
    async fn is_retry(answer: axum::response::Response) -> bool {
        let code = answer.status();
        let retry = code == StatusCode::SERVICE_UNAVAILABLE
            && answer
                .headers()
                .contains_key(axum::http::header::RETRY_AFTER);
        let body = axum::body::to_bytes(answer.into_body(), 64 * 1024)
            .await
            .expect("answer body");
        retry
            && serde_json::from_slice::<Value>(&body)
                .is_ok_and(|body| body["code"] == "sharing_source_retry")
    }
    async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.server.await;
    }
}

pub(super) async fn live_source_owner(fixture: &RealSourceStartFixture) -> super::SourceStartOwned {
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("registry")
        .first()
        .cloned()
        .expect("actual entry");
    entry
        .wait(std::time::Instant::now() + std::time::Duration::from_secs(1))
        .await
        .expect("actual actor")
}

/// Make the Source ingress ledger one the Store cannot answer for, or
/// restore it exactly: its row stays valid JSON (the table checks that) but
/// no longer decodes as custody.
async fn set_ledger_unreadable(fixture: &RealSourceStartFixture, unreadable: bool) {
    let client = fixture
        .selected
        .local_client()
        .expect("actual selected one-voter client");
    let statement = if unreadable {
        "UPDATE sharing_ingress_custody SET custody_json='['||custody_json||']' WHERE principal_kind='source'"
    } else {
        "UPDATE sharing_ingress_custody SET custody_json=substr(custody_json,2,length(custody_json)-2) WHERE principal_kind='source'"
    };
    client
        .execute(statement, hiqlite::params![])
        .await
        .expect("ledger fixture");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_review_routed_object_miss_and_subtitle_leave_live_owner() {
    use crate::sharing_client::persistence::HEADER;
    let mut fixture = real_source_start_fixture_with(SourceFixtureMode::Encoded, None).await;
    let live = LiveSourceSession::start(&fixture, false).await;
    let url = format!("{}/resources", live.operation);
    let mut recipe: Value = serde_json::from_slice(&live.status_body).unwrap();
    for object in ["seg99999.m4s", "subs/2/seg00000.vtt"] {
        recipe["resource"] = json!(object);
        let mut headers = fixture.headers.clone();
        headers.insert(HEADER, "v1".parse().unwrap());
        let reply = actual_resource_request(
            live.address,
            true,
            &url,
            headers,
            serde_json::to_vec(&recipe).unwrap(),
        )
        .await;
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE, "{object}");
        assert_eq!(reply.headers()["retry-after"], "1");
        let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["persistence"], "transient", "{object}");
        assert_eq!(body["code"], "sharing_start_unsupported", "{object}");
        let legacy = actual_resource_request(
            live.address,
            true,
            &url,
            fixture.headers.clone(),
            serde_json::to_vec(&recipe).unwrap(),
        )
        .await;
        assert_eq!(
            legacy.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{object}"
        );
        recipe["resource"] = json!("init.mp4");
        let reply = actual_resource_request(
            live.address,
            true,
            &url,
            fixture.headers.clone(),
            serde_json::to_vec(&recipe).unwrap(),
        )
        .await;
        assert_eq!(reply.status(), StatusCode::OK);
        assert!(!axum::body::to_bytes(reply.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap()
            .is_empty());
    }
    fixture.headers.insert(HEADER, "v1".parse().unwrap());
    set_ledger_unreadable(&fixture, true).await;
    let reply = live.status(&fixture).await;
    set_ledger_unreadable(&fixture, false).await;
    assert!(LiveSourceSession::is_retry(reply).await);
    live.assert_live(&fixture, "restored authority").await;
    live.stop().await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_review_routed_reference_registration_custody_and_direct_deadline() {
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    let mut fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let live = LiveSourceSession::start(&fixture, true).await;
    let starts = &fixture.state.source_http_starts;
    let entry = starts.entries.lock().unwrap()[0].clone();
    let mut recipe: Value = serde_json::from_slice(&live.status_body).unwrap();
    recipe["direct"] = json!(
        crate::http::sharing_direct_wire::DirectByteRequest::from_request(
            &axum::http::Method::HEAD,
            &HeaderMap::new()
        )
        .unwrap()
    );
    fixture.headers.insert(
        crate::sharing_client::persistence::HEADER,
        "v1".parse().unwrap(),
    );
    let url = format!("{}/direct", live.operation);
    let ask = |headers| {
        actual_resource_request(
            live.address,
            true,
            &url,
            headers,
            serde_json::to_vec(&recipe).unwrap(),
        )
    };
    async fn transient(reply: axum::response::Response) {
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply.headers()["retry-after"], "1");
        let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["persistence"],
            "transient"
        );
    }
    starts.fail_reference_read.store(1, Ordering::Release);
    transient(ask(fixture.headers.clone()).await).await;
    assert_eq!(starts.fail_reference_read.load(Ordering::Acquire), 0);
    set_ledger_unreadable(&fixture, true).await;
    let failed = ask(fixture.headers.clone()).await;
    set_ledger_unreadable(&fixture, false).await;
    transient(failed).await;
    let held = entry
        .registration_gate
        .acquire(Instant::now() + Duration::from_secs(2))
        .await
        .unwrap();
    let mut short = fixture.headers.clone();
    short.insert("x-plurx-budget-ms", 500u32.into());
    transient(ask(short).await).await;
    drop(held);
    starts.expire_direct_open.store(true, Ordering::Release);
    transient(ask(fixture.headers.clone()).await).await;
    assert!(!starts.expire_direct_open.load(Ordering::Acquire));
    // Fill this node's actual custody slots with distinct H1 drivers.
    // The ledger must refuse the next registration as a retry.
    use plurx_core::sharing_ingress_custody::INGRESS_CONNECTIONS_PER_NODE;
    let mut drivers = Vec::new();
    for _ in 0..INGRESS_CONNECTIONS_PER_NODE {
        let client = reqwest::Client::builder()
            .http1_only()
            .no_proxy()
            .build()
            .unwrap();
        let answer = client
            .post(format!("{}/status", live.operation))
            .headers(fixture.headers.clone())
            .body(live.status_body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let _ = answer.bytes().await.unwrap();
        drivers.push(client);
        if drivers.len() + 1 == INGRESS_CONNECTIONS_PER_NODE {
            // One node cannot fill the 32-entry local queue before the
            // eight-driver ledger limit. Hold duplicate references to an
            // open driver to exercise the earlier local admission check.
            use plurx_core::sharing_ingress_custody::INGRESS_CONNECTIONS_PER_SESSION;
            {
                let mut queue = entry.local_custody.lock().unwrap();
                assert_eq!(queue.len(), drivers.len());
                let held = queue[0].clone();
                queue.resize(INGRESS_CONNECTIONS_PER_SESSION, held);
            }
            let before = entry.registration_gate.1.load(Ordering::Relaxed);
            transient(ask(fixture.headers.clone()).await).await;
            assert_eq!(
                entry.registration_gate.1.load(Ordering::Relaxed),
                before,
                "local cap precedes a ledger registration"
            );
            entry.local_custody.lock().unwrap().truncate(drivers.len());
        }
    }
    assert_eq!(
        entry.local_custody.lock().unwrap().len(),
        INGRESS_CONNECTIONS_PER_NODE
    );
    transient(ask(fixture.headers.clone()).await).await;
    drop(drivers);
    tokio::time::timeout(Duration::from_secs(10), async {
        while live.status(&fixture).await.status() == StatusCode::SERVICE_UNAVAILABLE {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    live.assert_live(&fixture, "custody capacity recovered")
        .await;
    live.stop().await;
    fixture.shutdown().await;
}

/// A Store that cannot answer just now is not the session's end: Status
/// answers it as a retry and the owner's renewal tick keeps the session.
/// Nothing renews the lease meanwhile, so the lease the Store last confirmed
/// bounds that: once it has passed, the same refusal is terminal and the
/// tick itself retires the owner, though the Store still cannot say so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_unanswerable_store_passes_within_the_confirmed_lease_and_ends_past_it() {
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    session
        .assert_live(&fixture, "Status of the live copy")
        .await;
    let owned = live_source_owner(&fixture).await;
    set_ledger_unreadable(&fixture, true).await;
    assert!(
        LiveSourceSession::is_retry(session.status(&fixture).await).await,
        "a Store that cannot answer is a retry"
    );
    // A renewal tick runs to its end while the Store cannot answer: the
    // next one begins, and the owner is still not retiring.
    tokio::time::timeout(Duration::from_secs(30), owned.actor.ticks_for_test(2))
        .await
        .expect("renewal ticks run");
    assert!(
        !owned.actor.retirement_requested_for_test(),
        "the tick keeps the session while the lease holds"
    );
    assert_eq!(owned.actor.settlement_status(), None);
    owned.actor.lapse_lease_for_test();
    tokio::time::timeout(
        Duration::from_secs(15),
        owned.actor.retirement_requested_wait_for_test(),
    )
    .await
    .expect("past the confirmed lease the tick retires the owner");
    assert!(
        !LiveSourceSession::is_retry(session.status(&fixture).await).await,
        "past the confirmed lease nothing is answered as a retry"
    );
    set_ledger_unreadable(&fixture, false).await;
    // The owner settles promptly. Its settlement may itself have met the
    // Store that could not answer, and then says so rather than claiming a
    // clean release.
    let settled = tokio::time::timeout(Duration::from_secs(20), owned.actor.settled_for_test())
        .await
        .expect("the retired owner settles");
    assert!(
        matches!(
            settled,
            Ok(()) | Err(crate::transcode::source_actor::SourceWorkerError::Unresolved)
        ),
        "{settled:?}"
    );
    session.stop().await;
    fixture.shutdown().await;
}

/// The last cancelled HTTP/2 reader must release the Source slot even
/// while the producer is alive and has yet to publish that segment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_cancelled_h2_wait_releases_source_slot_and_short_budget_keeps_session() {
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeSilentViewer, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    let owned = live_source_owner(&fixture).await;
    let actor = &owned.actor;
    let production = actor.growing_fixture().expect("growing").production();
    assert!(!production.complete().await);
    let socket = tokio::net::TcpStream::connect(session.address)
        .await
        .expect("loopback");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("H2 handshake");
    let driver = tokio::spawn(driver);
    let request = |resource: &str, budget_ms: u32| {
        let mut recipe: Value = serde_json::from_slice(&session.status_body).expect("recipe");
        recipe["resource"] = json!(resource);
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("{}/resources", session.operation))
            .body(axum::body::Body::from(
                serde_json::to_vec(&recipe).expect("resource"),
            ))
            .expect("request");
        *request.headers_mut() = fixture.headers.clone();
        request
            .headers_mut()
            .insert("x-plurx-budget-ms", budget_ms.into());
        request
    };
    let released = || async {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let changed = actor.source_changed_for_test().notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if actor.source_body_count_for_test() == 0 {
                    return;
                }
                changed.await;
            }
        })
        .await
        .expect("Source slot released before the request deadline");
    };
    released().await;
    let unpublished = plurx_core::fmp4::segment_name(9999);
    let anchor = production.bank_anchor().await;
    {
        let response = sender.send_request(request(&unpublished, 20000));
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => panic!("early head: {:?}", result.map(|reply| reply.status())),
            () = actor.waiting_for_segment_for_test() => {}
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("never reached production wait"),
        }
        assert_eq!(actor.source_body_count_for_test(), 1);
    }
    released().await;
    assert_eq!(production.bank_anchor().await, anchor);
    assert!(!actor.retirement_requested_for_test());
    // Drain any coalesced wake left by the cancelled request. The short
    // budget must reach publication, not merely time out during routing.
    let _ = futures_util::FutureExt::now_or_never(actor.waiting_for_segment_for_test());
    let response = sender.send_request(request(&unpublished, 200));
    tokio::pin!(response);
    tokio::select! {
        biased;
        () = actor.waiting_for_segment_for_test() => {}
        result = &mut response => panic!("short request missed publication wait: {:?}", result.map(|reply| reply.status())),
    }
    let retry = response.await.expect("short budget");
    assert!(LiveSourceSession::is_retry(retry.map(axum::body::Body::new)).await);
    released().await;
    assert!(!actor.retirement_requested_for_test());
    let next = sender
        .send_request(request("index.m3u8", 8000))
        .await
        .expect("same channel");
    assert_eq!(next.status(), StatusCode::OK);
    let playlist = axum::body::to_bytes(axum::body::Body::new(next.into_body()), 4 * 1024 * 1024)
        .await
        .expect("playlist");
    assert!(playlist.starts_with(b"#EXTM3U"));
    drop(sender);
    driver.abort();
    let _ = driver.await;
    session.stop().await;
    fixture.shutdown().await;
}

/// The growing deadline judgement on a real owner: a wait over a producer
/// that advanced passes and keeps the owner; a stuck one is terminal and
/// retires it, with Revoke, and the owner settles. Judging the same stall
/// again (the request's own deadline after its inner wait) changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_stuck_producer_retires_its_owner_and_a_slow_one_does_not() {
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    session
        .assert_live(&fixture, "Status of the live copy")
        .await;
    let owned = live_source_owner(&fixture).await;
    let slow = owned.actor.deadline_refusal_for_test(false);
    assert!(slow.is_transient());
    assert!(!owned.actor.retirement_requested_for_test());
    session
        .assert_live(&fixture, "a slow producer keeps the session")
        .await;
    let stuck = owned.actor.deadline_refusal_for_test(true);
    assert!(!stuck.is_transient());
    assert!(owned.actor.retirement_requested_for_test());
    assert!(!owned.actor.deadline_refusal_for_test(true).is_transient());
    assert!(
        !LiveSourceSession::is_retry(session.status(&fixture).await).await,
        "a stuck producer's session is never answered as a retry"
    );
    tokio::time::timeout(
        Duration::from_secs(20),
        owned.actor.final_settlement_for_test(),
    )
    .await
    .expect("the stuck owner settles")
    .expect("settled cleanly");
    session.stop().await;
    fixture.shutdown().await;
}

/// A real copy's drive loop charges memory as it goes (each step checks the
/// charge covers its hold), and a finished copy returns all of it, though
/// its production stays up for its viewers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_real_copy_charges_what_it_holds() {
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    session
        .assert_live(&fixture, "Status of the live copy")
        .await;
    let owned = live_source_owner(&fixture).await;
    let production = owned
        .actor
        .growing_fixture()
        .expect("growing copy")
        .production();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !production.complete().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the fixture copy finishes");
    // A finished copy holds nothing: its charge goes back to the pool,
    // though the production that served it lives on for its viewers.
    let pool = fixture.state.transcode.admissions().copy_memory();
    tokio::time::timeout(Duration::from_secs(5), async {
        while production.memory_charge().0.is_some() || pool.usage().0 != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the finished copy releases its charge");
    let (_, peak) = production.memory_charge();
    assert!(peak > 0, "the copy was charged while it ran");
    session.stop().await;
    fixture.shutdown().await;
}

/// A segment request whose own deadline passes, its read parked, is judged
/// by production progress on the real owner. A copy that finished producing
/// committed nothing during the wait, and is still not stuck: the refusal
/// passes and the session stays live.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_finished_copys_segment_deadline_is_not_a_stall() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    session
        .assert_live(&fixture, "Status of the live copy")
        .await;
    let owned = live_source_owner(&fixture).await;
    let init = plurx_core::sharing_resources::SharingHlsResource::parse("init.mp4")
        .expect("the copy's init");
    // A hang here is the regression: the deadline must answer while the
    // parked read still holds its open.
    let refused = tokio::time::timeout(
        Duration::from_secs(20),
        owned
            .actor
            .open_resource_past_deadline_for_test(&init, Instant::now() + Duration::from_secs(2)),
    )
    .await
    .expect("the request answers at its deadline")
    .err()
    .expect("the parked read misses its deadline");
    assert_eq!(
        refused.error,
        crate::transcode::source_actor::SourceWorkerError::Deadline
    );
    assert!(refused.is_transient(), "a finished copy is not stuck");
    assert!(!owned.actor.retirement_requested_for_test());
    session
        .assert_live(&fixture, "the session outlives the missed deadline")
        .await;
    session.stop().await;
    fixture.shutdown().await;
}

/// The stall judgement reads lock-free mirrors of the real range: once the
/// copy has produced, they agree with the range itself, and the child's
/// delivered media was counted. A re-anchor a waiting viewer requests moves the
/// real read bank to the produced end at its next refresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_a_real_copy_mirrors_its_progress_and_applies_a_reanchor() {
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let session = LiveSourceSession::start(&fixture, false).await;
    session
        .assert_live(&fixture, "Status of the live copy")
        .await;
    let owned = live_source_owner(&fixture).await;
    let production = owned
        .actor
        .growing_fixture()
        .expect("growing copy")
        .production();
    let (mirror, real) = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (mirror, real) = production.stall_mirrors().await;
            if real.1 {
                return (mirror, real);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the fixture copy finishes");
    assert_eq!(
        (mirror.0, mirror.1),
        real,
        "the mirrors are the range's own counts"
    );
    assert!(real.0 > 1, "the copy committed its init and segments");
    assert!(mirror.2 > 0, "the child's delivered media was counted");
    let end = production.produced_end().expect("an origin");
    production
        .reanchor_at_head()
        .await
        .expect("the bank refreshes");
    assert_eq!(production.bank_anchor().await, end);
    assert!(!production.reanchor_pending());
    session.stop().await;
    fixture.shutdown().await;
}

/// A direct owner answers Status like a growing one: a refusal that passes
/// (its open bodies full, a ledger the Store cannot answer for) is a retry
/// and keeps the owner; a refusal that does not (its file replaced) retires
/// it, and the next Status is the terminal projection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_direct_status_retries_what_passes_and_retires_over_what_does_not() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(SourceFixtureMode::Direct, None).await;
    let session = LiveSourceSession::start(&fixture, true).await;
    session
        .assert_live(&fixture, "Status of the direct session")
        .await;
    let owned = live_source_owner(&fixture).await;
    assert!(owned.actor.is_direct());

    let mut bodies = Vec::new();
    while let Ok((_, guard)) = owned
        .actor
        .open_direct_start(Instant::now() + Duration::from_secs(5))
        .await
    {
        bodies.push(guard);
        assert!(bodies.len() <= 64, "the open-body limit holds");
    }
    assert!(
        LiveSourceSession::is_retry(session.status(&fixture).await).await,
        "full open bodies are a retry"
    );
    assert!(!owned.actor.retirement_requested_for_test());
    drop(bodies);
    session
        .assert_live(&fixture, "Status once bodies close")
        .await;

    set_ledger_unreadable(&fixture, true).await;
    let unreadable = LiveSourceSession::is_retry(session.status(&fixture).await).await;
    set_ledger_unreadable(&fixture, false).await;
    assert!(
        unreadable,
        "a ledger the Store cannot answer for is a retry"
    );
    assert!(!owned.actor.retirement_requested_for_test());
    session
        .assert_live(&fixture, "Status once the ledger reads")
        .await;

    // Two others watch the file, and either may see it replaced before the
    // next Status does. The owner's renewal tick ends the session, and Status
    // is then a retry until it settles. An answered Status, until its
    // connection has closed, cuts every connection of the session.
    let _ticks = owned.actor.hold_ticks_for_test().await;
    tokio::time::timeout(
        Duration::from_secs(20),
        owned.actor.responses_closed_for_test(),
    )
    .await
    .expect("every answered Status lets go of the session");
    // A file replaced under the session: its identity no longer matches.
    let path = owned.actor.source_path_for_test();
    let modified = std::fs::metadata(&path)
        .expect("source metadata")
        .modified()
        .expect("source mtime");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .expect("source file")
        .set_modified(modified + Duration::from_secs(60))
        .expect("replaced source");
    assert!(
        !LiveSourceSession::is_retry(session.status(&fixture).await).await,
        "a replaced file is never a retry"
    );
    assert!(
        owned.actor.retirement_requested_for_test(),
        "the terminal direct refusal retires the owner"
    );
    tokio::time::timeout(
        Duration::from_secs(20),
        owned.actor.final_settlement_for_test(),
    )
    .await
    .expect("the retired direct owner settles")
    .expect("settled cleanly");
    let answer = session.status(&fixture).await;
    assert_eq!(answer.status(), StatusCode::OK, "the terminal projection");
    let body = axum::body::to_bytes(answer.into_body(), 64 * 1024)
        .await
        .expect("terminal body");
    let projection: Value = serde_json::from_slice(&body).expect("terminal projection");
    assert!(projection.get("direct").is_none(), "{projection}");
    assert!(projection.get("state").is_some(), "{projection}");
    session.stop().await;
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_ten_minutes_of_published_segments_without_control() {
    Box::pin(actual_source_range_delivery(
        SourceFixtureMode::RangeSilentViewer,
    ))
    .await;
}

async fn actual_source_range_delivery(mode: SourceFixtureMode) {
    Box::pin(actual_source_range_delivery_with(mode, false)).await;
}
/// A measurement the Source records while a shared copy plays (here the
/// Dolby Vision levels backfill's graft, as a background pass writes it)
/// leaves the receiver's session answering. Every Status and resource request
/// re-checks the live file revision, and before the probe became an allowlist
/// in that revision the graft re-keyed the file, so the receiver's next
/// Status and every later playlist and segment were refused mid-playback.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_a_measurement_recorded_mid_session_keeps_the_receivers_session() {
    Box::pin(actual_source_range_delivery_with(
        SourceFixtureMode::RangeCopy,
        true,
    ))
    .await;
}
async fn actual_source_range_delivery_with(mode: SourceFixtureMode, graft_mid_session: bool) {
    let fixture = real_source_start_fixture_with(mode, None).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let sessions = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let response = actual_resource_request(
        address,
        true,
        &sessions,
        fixture.headers.clone(),
        fixture.request.clone(),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Start envelope");
    assert_eq!(
        status,
        StatusCode::OK,
        "{mode:?} range Start: {}",
        String::from_utf8_lossy(&bytes)
    );
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict Source envelope");
    assert!(!decoded.response().vod, "a growing copy is a bounded view");
    // A copy's output is the source's own geometry, whatever rung its plan
    // resolved (the Profile 7 fixture asks for a lower one).
    assert_eq!(
        decoded.response().height,
        180,
        "{mode:?}: the source's height"
    );
    assert!(receiver_presentation::response_presentable(
        decoded.response(),
        true,
        true
    ));
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    recipe["incarnation_id"] = json!(decoded.incarnation_id());
    recipe["session_id"] = json!(decoded.response().session_id);
    recipe["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    let operation = format!("{sessions}/{request}");
    if graft_mid_session {
        let file = fixture
            .state
            .store
            .get_file(1)
            .await
            .expect("stored file")
            .expect("the shared file");
        assert!(fixture
            .state
            .store
            .merge_file_probe_dv_levels(
                file.id,
                file.size,
                file.mtime,
                &plurx_core::scan::dv_levels::DvLevelsRecord::unreadable("mid-session"),
            )
            .await
            .expect("DV levels graft"));
    }
    let response = actual_resource_request(
        address,
        true,
        &format!("{operation}/status"),
        fixture.headers.clone(),
        serde_json::to_vec(&recipe).expect("status body"),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("Status envelope");
    assert_eq!(
        status,
        StatusCode::OK,
        "{mode:?} Status after Start: {}",
        String::from_utf8_lossy(&bytes)
    );
    let confirmed = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict Source status envelope");
    assert_eq!(confirmed.incarnation_id(), decoded.incarnation_id());
    assert_eq!(
        confirmed.response().session_id,
        decoded.response().session_id
    );
    let mut playlist = recipe.clone();
    playlist["resource"] = json!(decoded
        .response()
        .playlist_url
        .strip_prefix(&format!("/api/v1/hls/{}/", decoded.response().session_id))
        .expect("session playlist"));
    let response = actual_resource_request(
        address,
        true,
        &format!("{operation}/resources"),
        fixture.headers.clone(),
        serde_json::to_vec(&playlist).expect("playlist body"),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("playlist bytes");
    assert_eq!(
        status,
        StatusCode::OK,
        "{mode:?} playlist: {}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(bytes.starts_with(b"#EXTM3U"));
    if matches!(mode, SourceFixtureMode::RangeSilentViewer) {
        use std::time::{Duration, Instant};
        // Consume only advertised segments. No control, no guessed request
        // at the head and no unpublished-segment reanchor.
        let mut text = String::from_utf8(bytes.to_vec()).expect("playlist");
        if text.contains("#EXT-X-STREAM-INF") {
            let variant = text
                .lines()
                .skip_while(|line| !line.starts_with("#EXT-X-STREAM-INF"))
                .nth(1)
                .expect("variant");
            let (next, body) =
                actual_range_resource(address, &operation, &fixture, &playlist, variant).await;
            playlist = next;
            text = String::from_utf8(body.to_vec()).expect("variant");
        }
        let mut seen = 0;
        let mut seconds = 0.0;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let before = seen;
            for (duration, uri) in text
                .lines()
                .zip(text.lines().skip(1))
                .filter_map(|(tag, uri)| Some((tag.strip_prefix("#EXTINF:")?, uri)))
                .skip(before)
            {
                let (_, body) =
                    actual_range_resource(address, &operation, &fixture, &playlist, uri).await;
                assert!(!body.is_empty());
                seconds += duration.split(',').next().unwrap().parse::<f64>().unwrap();
                seen += 1;
            }
            if text.contains("#EXT-X-ENDLIST") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "production stopped at {seconds}s"
            );
            if seen == before {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let uri = playlist["resource"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap();
            let (_, body) =
                actual_range_resource(address, &operation, &fixture, &playlist, uri).await;
            text = String::from_utf8(body.to_vec()).expect("reload");
        }
        assert!((seconds - 600.0).abs() < 0.2, "served {seconds} seconds");
    }
    if matches!(
        mode,
        SourceFixtureMode::RangeAudioCopy
            | SourceFixtureMode::RangeDolbyVisionConverted
            | SourceFixtureMode::RangeWebNativeAudioCopy
    ) {
        let init = actual_range_init(address, &operation, &fixture, &playlist, &bytes).await;
        let has = |needle: &[u8]| init.bytes.windows(needle.len()).any(|w| w == needle);
        let video = init.video().expect("the AV init carries its video");
        assert_eq!(init.tracks.len(), 2, "{mode:?}: video and audio");
        if matches!(mode, SourceFixtureMode::RangeWebNativeAudioCopy) {
            // Chrome decodes no E-AC-3: its AAC sink takes the conversion.
            assert!(has(b"mp4a") && !has(b"ec-3"), "E-AC-3 converts to AAC");
            assert!(!video.dolby_vision_config, "SDR video");
        } else if matches!(mode, SourceFixtureMode::RangeAudioCopy) {
            // E-AC-3 passes through, so the muxer's Dolby brand reached this
            // output: the case the canonical/AV companion check must accept.
            assert!(has(b"ec-3") && has(b"dec3"), "E-AC-3 passes through");
            assert!(!has(b"mp4a"), "E-AC-3 is not converted");
            assert!(!video.dolby_vision_config, "SDR video");
        } else {
            // TrueHD converts to AAC; the Profile 8.1 conversion keeps its
            // Dolby Vision record and brand on the served video.
            let master = String::from_utf8_lossy(&bytes);
            assert!(
                master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08."),
                "Profile 8.1 signalled: {master}"
            );
            assert!(has(b"mp4a") && !has(b"mlpa"), "TrueHD converts to AAC");
            assert!(video.dolby_vision_config, "Dolby Vision record kept");
            assert!(has(b"dby1"), "Dolby Vision brand kept");
        }
    }
    let response = actual_resource_request(
        address,
        true,
        &format!("{operation}/end"),
        fixture.headers.clone(),
        serde_json::to_vec(&recipe).expect("End body"),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("End receipt");
    assert_eq!(
        status,
        StatusCode::OK,
        "{mode:?} End: {}",
        String::from_utf8_lossy(&bytes)
    );
    let receipt: Value = serde_json::from_slice(&bytes).expect("End receipt");
    assert_eq!(receipt["settled"], json!(true));
    assert_eq!(receipt["incarnation_id"], json!(decoded.incarnation_id()));
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
}
/// The receiver half of the production web Start (2026-11-21: published on
/// the Source, never fetched, `sharing_start_unresolved` at the viewer). The
/// receiver's own pinned-connection client sends the range Start with the
/// viewer's start clock and all three affirmations, re-posts typed "not yet"
/// answers as its owner does, confirms with Status on a fresh connection, and
/// then runs the owner's acceptance and B's public projection on what came
/// back. The bounded view is the Source's growing copy with its rolling
/// control lease, and the reply B publishes must be one a shared client binds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_receiver_consumes_the_range_copy_start_the_source_published() {
    use crate::sharing_client::{PeerConnection, SourcePeerLineage, SourcePeerSession, StartRetry};
    use std::time::Duration;
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let endpoint = plurx_core::sharing::Endpoint {
        ipv4: std::net::Ipv4Addr::LOCALHOST,
        ipv6: None,
        ts_fqdn: "source.fixture.ts.net".into(),
        port: address.port(),
        spki_sha256: "0".repeat(64),
    };
    let credential = plurx_core::secrets::Secret::from_cleartext(
        fixture.headers["authorization"]
            .to_str()
            .expect("credential header")
            .strip_prefix("CinemaShare ")
            .expect("CinemaShare credential"),
    );
    let viewer = fixture.headers["cinemashare-viewer"]
        .to_str()
        .expect("viewer header")
        .to_owned();
    let wrapper = String::from_utf8(fixture.request.clone()).expect("canonical wrapper");
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    // B retains the viewer's own request; the wrapper's session is that
    // request with B's request and playback identities.
    let request_json = recipe["session"].to_string();
    let connect = || async {
        PeerConnection::fixture_verified(
            tokio::net::TcpStream::connect(address)
                .await
                .expect("pinned Source connection"),
            endpoint.clone(),
        )
        .await
        .expect("receiver peer connection")
    };
    let mut peer = connect().await;
    let viewer_end = tokio::time::Instant::now() + Duration::from_secs(120);
    let decoded = loop {
        let remaining = viewer_end.saturating_duration_since(tokio::time::Instant::now());
        match peer
            .file_start(
                &credential,
                &fixture.reference,
                &viewer,
                &wrapper,
                Some(remaining),
            )
            .await
        {
            Err(error) if StartRetry::from_peer(error).is_some() => {
                let retry = StartRetry::from_peer(error).expect("typed retry");
                assert!(
                    tokio::time::Instant::now() < viewer_end,
                    "the Source never published the range Start"
                );
                tokio::time::sleep(Duration::from_secs(retry.retry_after_secs)).await;
            }
            result => break result.expect("receiver Start exchange"),
        }
    };
    let affirmed = peer.receiver_presentation_affirmed();
    assert!(affirmed, "the receiver's Start affirms bounded ranges");
    let crate::http::sharing_direct_wire::DecodedSourceStart::Hls(decoded) = decoded else {
        panic!("an HLS range Start");
    };
    let (_, incarnation, response) = (*decoded).into_parts();
    assert!(!response.vod, "a range Start runs the growing copy");
    // The owner's acceptance of the received Start (`run_owner`).
    let client_range = receiver_presentation::client_supports_range(&request_json);
    assert!(receiver_presentation::response_presentable(
        &response,
        client_range,
        affirmed
    ));
    assert!(
        crate::http::sharing_start_decode::delivered_range_presentable(&request_json, &response)
    );
    let known = SourcePeerLineage::from_start(incarnation, &response).expect("Source lineage");
    let session = SourcePeerSession::new(fixture.reference.clone(), &fixture.request)
        .expect("receiver peer session");
    // Status on a fresh pinned connection, as the owner's confirmation opens.
    let status = connect()
        .await
        .file_status(&credential, &viewer, &session, &known)
        .await
        .expect("receiver Status after Start");
    let confirmed = status.response().expect("HLS Status").clone();
    // The copy advertises the lease it keeps: the shared session lease.
    let source_control = response.control.clone().expect("Source control bootstrap");
    assert_eq!(
        source_control.lease_timeout_ms,
        crate::transcode::source_actor::GROWING_LEASE_TIMEOUT_MS_FOR_TEST
    );
    // One control exchange, relayed as B relays its viewer's, on a fresh
    // pinned connection: the Source accepts it and reports the same lease.
    // The copy may start on the keyframe before zero; a control position is
    // never negative, and zero is inside the produced range either way.
    let origin = response
        .media_origin_ms
        .expect("signed bounded origin")
        .max(0);
    let exchange = {
        use crate::playback_control as pc;
        pc::ControlRequestV1 {
            intent: None,
            protocol: pc::PROTOCOL_V1.to_owned(),
            generation: source_control.generation.clone(),
            control_epoch: source_control.control_epoch,
            client_instance_id: "6f1c2d1e-7f9a-4b8e-9d3c-2a1b0c9d8e7f".to_owned(),
            sequence: 1,
            demand: pc::PlaybackDemand::Active,
            position_ms: origin,
            buffered_from_ms: Some(origin),
            buffered_through_ms: origin + 500,
            playback_rate: 1.0,
            render_state: pc::RenderState::Rendering,
            seek_target_ms: None,
            observed_download_bps: None,
            selection: pc::ClientSelection {
                quality: pc::QualitySelection::Original,
                audio_track: None,
                subtitle: pc::SubtitleSelection {
                    mode: pc::SubtitleMode::Off,
                    track: None,
                },
                audio_offset_ms: 0,
                codec: pc::CodecPolicy::Auto,
                dynamic_range: pc::DynamicRangePolicy::Auto,
            },
            capabilities: Some(pc::DynamicCapabilities {
                presentation_target: None,
                decoder_caps: None,
                platform: pc::ClientPlatform::Web,
                max_height: 1080,
                codecs: vec![pc::CodecPolicy::H264],
                dynamic_ranges: vec![pc::DynamicRangePolicy::Sdr],
                dual_player_preparation: false,
            }),
            observation: None,
            acknowledgement: None,
            supported_actions: Some(vec!["hold".to_owned(), "retry_resource".to_owned()]),
        }
    };
    // The live copy's own expiry, read at chosen instants: a renewal at or
    // after `before` keeps it alive one lease past `before`; without one, it
    // has expired by then. No wall-clock wait or tolerance is involved.
    let request_id = Uuid::parse_str(
        recipe["session"]["request_id"]
            .as_str()
            .expect("Source request"),
    )
    .expect("Source request id");
    let growing = fixture
        .state
        .source_http_starts
        .growing_fixture(request_id)
        .expect("the range Start is served from a growing copy");
    let lease = Duration::from_millis(u64::from(
        crate::transcode::source_actor::GROWING_LEASE_TIMEOUT_MS_FOR_TEST,
    ));
    let renewed_since = |before: std::time::Instant| !growing.activity_expired_at(before + lease);
    let before = std::time::Instant::now();
    let accepted = connect()
        .await
        .file_control(&credential, &viewer, &session, &known, &exchange)
        .await
        .expect("relayed control exchange")
        .into_outcome()
        .expect("the Source accepts the exchange");
    assert_eq!(accepted.accepted_sequence, 1);
    assert!(
        renewed_since(before),
        "an accepted exchange renews the copy"
    );
    let kept = accepted.lease.expires_at_unix_ms - accepted.server_time_unix_ms;
    let advertised = i64::from(crate::transcode::source_actor::GROWING_LEASE_TIMEOUT_MS_FOR_TEST);
    assert!(
        kept > i64::from(crate::playback_control::ROLLING_LEASE_TIMEOUT_MS) && kept <= advertised,
        "the copy reports the lease it advertised, not the rolling one: {kept} ms"
    );
    // (d) B's own Status says B's owner is alive, not that anyone watches.
    let before = std::time::Instant::now();
    connect()
        .await
        .file_status(&credential, &viewer, &session, &known)
        .await
        .expect("receiver Status");
    assert!(!renewed_since(before), "Status does not renew the copy");
    // (c) Every resource the viewer fetches renews it: the playlist, and the
    // initialization segment it names.
    let operation = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions/{request_id}",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let mut lineage = recipe.clone();
    lineage["incarnation_id"] = json!(incarnation);
    lineage["session_id"] = json!(response.session_id);
    lineage["control_epoch"] = json!(source_control.control_epoch);
    let prefix = format!("/api/v1/hls/{}/", response.session_id);
    let fetch = |resource: String| {
        let mut body = lineage.clone();
        body["resource"] = json!(resource);
        let headers = fixture.headers.clone();
        let url = format!("{operation}/resources");
        async move {
            let response = actual_resource_request(
                address,
                true,
                &url,
                headers,
                serde_json::to_vec(&body).expect("resource body"),
            )
            .await;
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .expect("resource bytes");
            assert_eq!(
                status,
                StatusCode::OK,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
            bytes
        }
    };
    let before = std::time::Instant::now();
    let playlist = fetch(
        response
            .playlist_url
            .strip_prefix(&prefix)
            .expect("session playlist")
            .to_owned(),
    )
    .await;
    assert!(renewed_since(before), "a playlist fetch renews the copy");
    let playlist = String::from_utf8(playlist.to_vec()).expect("playlist text");
    let init = playlist
        .lines()
        .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\""))
        .and_then(|rest| rest.split('"').next())
        .expect("the copy's playlist names its initialization segment")
        .to_owned();
    let before = std::time::Instant::now();
    fetch(init).await;
    assert!(renewed_since(before), "an init fetch renews the copy");
    // (a) Exchanges whose anchor is past everything produced are refused,
    // as B's 500 ms retries of one would be, and renew nothing. (b) So the
    // copy that serves nothing more retires one lease after it last served,
    // yet still outlives the old 60 s window.
    let last_served = std::time::Instant::now();
    let beyond = response.duration_ms.expect("fixture duration") + 1_000;
    for sequence in 2..=4 {
        let mut refused = exchange.clone();
        refused.sequence = sequence;
        refused.position_ms = beyond;
        refused.buffered_from_ms = Some(beyond);
        refused.buffered_through_ms = beyond;
        let answer = connect()
            .await
            .file_control(&credential, &viewer, &session, &known, &refused)
            .await
            .map(|receipt| receipt.into_outcome());
        assert!(
            !matches!(answer, Ok(Ok(_))),
            "an anchor past the produced range is refused"
        );
    }
    assert!(
        !renewed_since(last_served),
        "refusals do not renew the copy"
    );
    assert!(
        !growing.activity_expired_at(last_served + Duration::from_secs(61)),
        "the copy outlives 60 s after it last served"
    );
    assert!(
        growing.activity_expired_at(last_served + lease),
        "it retires one lease after it last served"
    );
    assert_eq!(confirmed.session_id, response.session_id);
    let source_session = Uuid::parse_str(&response.session_id).expect("Source session");
    let receiver_session = Uuid::new_v4();
    let receiver_incarnation = Uuid::new_v4();
    let public = crate::http::sharing_playback_wire::project_shared_start_with_receiver(
        confirmed,
        source_session,
        receiver_session,
        receiver_incarnation,
        1,
        affirmed && client_range,
    )
    .expect("B projects the Start the Source published");
    // What every shared client binds (web `sharedPlaybackStartContext`,
    // Apple and Android `bindInitial`): B's session, control and lease.
    assert!(!public.vod);
    assert!(public.media_origin_ms.is_some());
    assert_eq!(public.session_id, receiver_session.to_string());
    let control = public.control.expect("B control bootstrap");
    assert_eq!(
        control.url,
        format!("/api/v1/hls/{receiver_session}/control")
    );
    assert_eq!(control.generation, receiver_incarnation.to_string());
    assert_eq!(control.next_exchange_ms, 5000);
    assert_eq!(
        control.lease_timeout_ms,
        crate::playback_control::VOD_LEASE_TIMEOUT_MS
    );
    connect()
        .await
        .file_end(&credential, &viewer, &session, Some(&known))
        .await
        .expect("receiver End");
    let _ = stop.send(());
    let _ = server.await;
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_dolby_vision_converted_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionConverted,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_native_hdr10_copy_h1_h2_vtt_and_held_body_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::NativeHdr10Copy,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_dolby_vision_base_encoded_to_sdr_h1_h2_and_confirmed_end() {
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionCompatibleEncoded,
    ))
    .await;
}
/// A Profile 5 encode over sharing, delivered as local delivers it: on the
/// committed real Profile 5 control, the Source's own two pixel-proof
/// children prove that the RPU changes pixels, the verdict is recorded, and
/// the planner tone-maps through the RPU renderer without a second proof.
/// The renderer is jellyfin-ffmpeg's `tonemapx`; a build without it SKIPs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_profile5_encoded_to_sdr_h1_h2_and_confirmed_end() {
    if !crate::ffmpeg::has_dovi_reshape().await {
        eprintln!(
            "SKIP: this ffmpeg has no Dolby-aware tonemapx renderer to encode Profile 5 with"
        );
        return;
    }
    Box::pin(actual_source_resource_delivery(
        SourceFixtureMode::DolbyVisionProfile5Encoded,
    ))
    .await;
}
/// A refuted Profile 5 proof is a verdict: the Source records it, the
/// planner then answers exactly what it answers locally (the build cannot
/// render this source) as a definite refusal, and a later start reads the
/// remembered verdict instead of proving again. No probe runs in the planner.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_profile5_refuted_proof_plans_like_local_and_spawns_no_second_probe() {
    use axum::response::IntoResponse;
    use std::sync::atomic::Ordering;
    let fixture =
        real_source_start_fixture_with(SourceFixtureMode::DolbyVisionProfile5Encoded, None).await;
    let hooks = fixture.state.transcode.test_hooks();
    hooks
        .dovi_pixel_proof_script
        .lock()
        .expect("script")
        .push_back(crate::ffmpeg::DoviPixelProof::Refuted);
    let start = |request: Vec<u8>| {
        fixture_start(
            axum::extract::State((*fixture.state).clone()),
            fixture.headers.clone(),
            axum::extract::Path((
                fixture.reference.item_id.as_str().to_owned(),
                fixture.reference.file_id.as_str().to_owned(),
            )),
            axum::body::Body::from(request),
        )
    };
    let refused = |error: ApiError| async move {
        let denied = error.into_response();
        assert_eq!(denied.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let bytes = axum::body::to_bytes(denied.into_body(), 4096)
            .await
            .expect("typed refusal");
        let body: Value = serde_json::from_slice(&bytes).expect("JSON refusal");
        assert_eq!(body["code"], "sharing_start_unsupported");
    };
    refused(
        start(fixture.request.clone())
            .await
            .expect_err("a refuted Profile 5 source has no renderer route"),
    )
    .await;
    let file = fixture
        .state
        .store
        .get_file(1)
        .await
        .expect("file")
        .expect("file");
    assert_eq!(
        fixture.state.transcode.dovi_proof_verdict(&file),
        Some(false),
        "the Source's refuted proof is a remembered verdict"
    );
    assert_eq!(
        hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst),
        1,
        "one proof, the Source's; the planner read its verdict"
    );
    let mut again: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    again["session"]["request_id"] = json!(Uuid::new_v4());
    refused(
        start(serde_json::to_vec(&again).expect("second recipe"))
            .await
            .expect_err("the remembered verdict refuses again"),
    )
    .await;
    assert_eq!(
        hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst),
        1,
        "a remembered verdict runs no second proof"
    );
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_bound_invocation_projects_the_complete_start_response() {
    use super::super::hls::{prepare_source_playback, CreateSession, SourceCopyPresentation};
    use plurx_core::sharing_source_sessions::{
        SourceClaimOutcome, SourceIntentRead, SourceSessionRequest,
    };
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request_id = recipe["session"]["request_id"]
        .as_str()
        .expect("request id")
        .to_owned();
    let session_body: CreateSession =
        serde_json::from_value(recipe["session"].clone()).expect("complete session");
    let mut prepared = Box::pin(prepare_source_playback(
        &fixture.state,
        &fixture.headers,
        fixture.reference.clone(),
        session_body,
    ))
    .await
    .expect("actual Source preparation");
    let session = Uuid::new_v4().to_string();
    let incarnation_id = Uuid::new_v4();
    let incarnation = incarnation_id.to_string();
    let mut info = crate::transcode::StartInfo::source_vod_response_for_test(
        &session,
        2_000,
        180,
        prepared.request().kind,
        prepared.request().audio_delivery.clone(),
    );
    info.vod = false;
    assert!(
        prepared
            .start_response(&fixture.state, &info, &incarnation, 7)
            .await
            .is_err(),
        "an unbound preparation has no presentation to describe"
    );
    // Reach the bound invocation exactly as own_start does: current intent,
    // the claim against the observed member floor, then the bind.
    let (hash, _) = current_reference(&fixture.state, &fixture.headers, &fixture.reference)
        .await
        .expect("current reference");
    let now = crate::state::clock_ms();
    let SourceIntentRead::Ready(intent) = fixture
        .state
        .store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: prepared.principal().clone(),
                request_id,
                request_fingerprint: prepared.fingerprint().into(),
                playback_id: prepared.request().playback_id.clone(),
                incarnation_id,
                ingress_registry_boot_id: fixture.state.sharing.accepted_drivers.boot_id(),
                now_ms: now,
                claim_expires_at_ms: now + 60_000,
                credential_hash: hash,
                item_id: fixture.reference.item_id.clone(),
                file_id: fixture.reference.file_id.clone(),
                file_revision: fixture.reference.revision.clone(),
            },
            &fixture.state.sharing.key,
        )
        .await
        .expect("current Source intent")
    else {
        panic!("ready Source intent")
    };
    let members = fixture
        .state
        .cluster
        .test_membership()
        .observe_source_authority()
        .await
        .expect("member observation")
        .expect("member floor");
    let SourceClaimOutcome::Acquired(binding) = fixture
        .state
        .store
        .claim_source_media_session(&intent, &members)
        .await
        .expect("claim")
    else {
        panic!("fresh Source claim")
    };
    prepared
        .bind_source_invocation(&binding, SourceCopyPresentation::BoundedRange)
        .expect("bind the exact fresh invocation");
    let response = prepared
        .start_response(&fixture.state, &info, &incarnation, 7)
        .await
        .expect("complete Source response");
    assert_eq!(response.session_id, session);
    assert_eq!(response.playlist_url, info.playlist_url);
    assert_eq!(response.duration_ms, info.duration_ms);
    assert_eq!(response.height, info.target_height);
    assert_eq!(response.encoder, info.encoder);
    assert_eq!(response.media_origin_ms, Some(0));
    assert!(!response.vod, "a copy is a bounded view");
    assert_eq!(response.prior_kbps, None);
    assert_eq!(response.plan_notes, prepared.plan_notes_for_test());
    let control = response.control.as_ref().expect("private control");
    assert_eq!(control.generation, incarnation);
    assert_eq!(control.control_epoch, 7);
    assert_eq!(control.url, format!("/api/v1/hls/{session}/control"));
    assert!(prepared
        .start_response(&fixture.state, &info, &incarnation, 0)
        .await
        .is_err());
    assert!(prepared
        .start_response(&fixture.state, &info, "not-an-incarnation", 7)
        .await
        .is_err());
    // The existing Dolby Vision affirmation must not add a local HDR10+
    // reporting row to the closed shared response, even for generated media.
    prepared.relay_enhancement();
    info.hdr10plus_carried = true;
    info.hdr10plus_generated = true;
    assert!(matches!(
        info.kind,
        crate::transcode::SessionKind::Copy { .. }
    ));
    let shared = prepared
        .start_response(&fixture.state, &info, &incarnation, 7)
        .await
        .expect("complete generated Source response");
    let wire = serde_json::to_value(&shared).expect("serializable Source response");
    let wire = wire.as_object().expect("Source response fields");
    assert!(!wire.contains_key("hdr10plus"));
    fixture.shutdown().await;
}
/// Every video sample of one delivered media segment, as the Dolby Vision
/// RPU NAL units (HEVC type 62) its length-prefixed sample carries.
fn delivered_rpus(init: &[u8], segment: &[u8]) -> Vec<Vec<Vec<u8>>> {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let mut reader = FragmentReader::new();
    reader.push(init);
    reader.push(segment);
    let Some(Unit::Init(init)) = reader.next_unit().expect("delivered init") else {
        panic!("a delivered init");
    };
    let video = init.video().expect("delivered video track");
    let (track, length_size) = (video.id, usize::from(video.nal_length_size));
    let mut samples = Vec::new();
    while let Some(unit) = reader.next_unit().expect("delivered media") {
        let Unit::Fragment(fragment) = unit else {
            continue;
        };
        for (_, data) in fragment.samples_with_bytes(track) {
            let data = data.expect("sample inside its mdat");
            let mut rpus = Vec::new();
            let mut at = 0;
            while at < data.len() {
                let header = data
                    .get(at..at + length_size)
                    .expect("complete NAL length prefix");
                let len = header
                    .iter()
                    .fold(0usize, |len, byte| (len << 8) | usize::from(*byte));
                let nal = data
                    .get(at + length_size..at + length_size + len)
                    .expect("NAL unit inside its sample");
                if nal.first().is_some_and(|byte| (byte >> 1) & 0x3f == 62) {
                    rpus.push(nal.to_vec());
                }
                at += length_size + len;
            }
            samples.push(rpus);
        }
    }
    samples
}
async fn actual_source_resource_delivery(mode: SourceFixtureMode) {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(mode, None).await;
    let native = matches!(
        mode,
        SourceFixtureMode::RangeNativeCopy
            | SourceFixtureMode::NativeEncoded
            | SourceFixtureMode::NativeHdr10Copy
    );
    let dolby_vision = matches!(
        mode,
        SourceFixtureMode::DolbyVisionPreserved | SourceFixtureMode::DolbyVisionConverted
    );
    // A Profile 8.1 copy delivered as its HDR10 base.
    let base_copy = matches!(
        mode,
        SourceFixtureMode::DolbyVisionUnaffirmed | SourceFixtureMode::DolbyVisionStripped
    );
    let mut delivered_init: Option<Vec<u8>> = None;
    let mut unsupported: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    unsupported["session"]["previous_session_id"] = json!(Uuid::new_v4());
    unsupported["session"]["request_id"] = json!(Uuid::new_v4());
    let denied = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(serde_json::to_vec(&unsupported).expect("complete prior recipe")),
    )
    .await
    .expect_err("foreign predecessor denied before Source preparation");
    use axum::response::IntoResponse;
    assert_eq!(
        denied.into_response().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("registry")
        .iter()
        .all(|entry| entry.actual_finished()));
    let response = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect("actual Start");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("full DTO");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .unwrap_or_else(|error| {
            panic!(
                "strict actual Start: {error:?}: {}",
                String::from_utf8_lossy(&bytes)
            )
        });
    if matches!(mode, SourceFixtureMode::DolbyVisionProfile5Encoded) {
        // The Source's own proof reached the verdict the planner then read.
        let file = fixture
            .state
            .store
            .get_file(1)
            .await
            .expect("file")
            .expect("file");
        assert_eq!(
            fixture.state.transcode.dovi_proof_verdict(&file),
            Some(true),
            "the real Profile 5 RPU changes pixels through the renderer"
        );
    }
    let expected_range = match mode {
        SourceFixtureMode::Hdr10
        | SourceFixtureMode::NativeHdr10Copy
        | SourceFixtureMode::DolbyVisionUnaffirmed
        | SourceFixtureMode::DolbyVisionStripped => Some("hdr10"),
        SourceFixtureMode::Hdr10Sdr
        | SourceFixtureMode::DolbyVisionCompatibleEncoded
        | SourceFixtureMode::DolbyVisionProfile5Encoded => Some("sdr"),
        SourceFixtureMode::DolbyVisionPreserved | SourceFixtureMode::DolbyVisionConverted => {
            Some("dolby_vision")
        }
        _ => None,
    };
    if let Some(range) = expected_range {
        assert_eq!(
            decoded.response().delivered_dynamic_range.as_deref(),
            Some(range)
        );
        // The Start B relays: its own decoder and presentability check admit
        // exactly what the Source delivered for the caps it forwarded.
        let session = serde_json::to_string(
            &serde_json::from_slice::<Value>(&fixture.request).expect("recipe")["session"],
        )
        .expect("session JSON");
        assert!(
            super::super::sharing_start_decode::delivered_range_presentable(
                &session,
                decoded.response()
            ),
            "B must present the {range} Start the Source planned for these caps"
        );
    }
    // The Source says why a Dolby Vision viewer got the base, and only then.
    assert_eq!(
        decoded
            .response()
            .plan_notes
            .iter()
            .any(|note| note == receiver_presentation::DOLBY_VISION_WITHHELD_NOTE),
        matches!(mode, SourceFixtureMode::DolbyVisionUnaffirmed),
        "plan notes: {:?}",
        decoded.response().plan_notes
    );
    if dolby_vision {
        // Profile 8.1 preserved, and Profile 7 converted to 8.1.
        assert_eq!(decoded.response().delivered_dolby_vision_profile, Some(8));
        // The FEL / RPU / DYN rows local playback shows: computed by the
        // Source, decoded by B's closed Start decoder, and carried unchanged
        // into the Start B answers its own client with.
        let enhancement = decoded
            .response()
            .enhancement
            .clone()
            .expect("a Dolby Vision Start carries its enhancement rows");
        assert!(enhancement.is_well_formed());
        assert!(!enhancement.details.is_empty(), "{enhancement:?}");
        let source_session =
            Uuid::parse_str(&decoded.response().session_id).expect("Source session");
        let client = super::super::sharing_playback_wire::project_shared_start_with_receiver(
            decoded.response().clone(),
            source_session,
            Uuid::new_v4(),
            Uuid::new_v4(),
            3,
            true,
        )
        .expect("B's client Start");
        assert_eq!(client.enhancement, Some(enhancement.clone()));
        assert_eq!(
            serde_json::to_value(&client).expect("client Start")["enhancement"],
            serde_json::to_value(&enhancement).expect("rows")
        );
    } else {
        assert_eq!(decoded.response().delivered_dolby_vision_profile, None);
    }
    if matches!(mode, SourceFixtureMode::DolbyVisionUnaffirmed) {
        // A receiver that never affirmed relay may be one whose decoder
        // refuses the rows: it is sent none.
        assert!(decoded.response().enhancement.is_none());
    }
    let mut recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    recipe["incarnation_id"] = json!(decoded.incarnation_id());
    recipe["session_id"] = json!(decoded.response().session_id);
    recipe["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let url = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions/{request}/resources",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    if matches!(mode, SourceFixtureMode::NativeEncoded) {
        // Order a real singleton heartbeat between the native resource's
        // bound renewal guard and its SQL proposal. The old proposal must
        // refuse and the same request must still return its actual master.
        let (bound, propose, refused) =
            plurx_core::store::HiqliteAuthStore::validation_pause_source_renewal(
                decoded.incarnation_id(),
            );
        recipe["resource"] = json!("master.m3u8?subtitle=0");
        let request = actual_resource_request(
            address,
            true,
            &url,
            fixture.headers.clone(),
            serde_json::to_vec(&recipe).expect("heartbeat collision request"),
        );
        let collision = async {
            let bound = bound.await.expect("actual renewal clock bound");
            // The guard allows heartbeats committed while a write is in
            // flight. Cross its exact upper bound before writing a heartbeat.
            let bound = bound.saturating_add(
                plurx_core::cluster::timing::membership::SOURCE_MEMBER_OBSERVATION_MAX_AGE_MS,
            );
            let remaining = bound
                .saturating_add(1)
                .saturating_sub(crate::state::clock_ms());
            tokio::time::sleep(Duration::from_millis(remaining.max(0) as u64)).await;
            fixture
                .state
                .cluster
                .test_membership()
                // Always commits, and in order with the periodic heartbeat, so
                // an older one cannot land after it.
                .publish_ingress_custody_boot()
                .await
                .expect("commit real same-member heartbeat");
            propose.send(()).expect("release the guarded proposal");
            refused.await.expect("original bound SQL refuses");
        };
        let (response, ()) = tokio::time::timeout(Duration::from_secs(25), async {
            tokio::join!(request, collision)
        })
        .await
        .expect("membership collision and resource fit their existing deadline");
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "fresh same-owner renewal"
        );
        assert_eq!(
            response.headers()["cinemashare-resource"],
            "master.m3u8?subtitle=0"
        );
        let playlist = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("real master bytes");
        assert!(std::str::from_utf8(&playlist)
            .expect("real master text")
            .contains("subs/1/index.m3u8"));
    }
    // An HDR or Dolby Vision session opens on the master even without a
    // selected subtitle: only the master can say VIDEO-RANGE and
    // SUPPLEMENTAL-CODECS.
    let ranged_without_subtitles =
        !native && matches!(expected_range, Some("hdr10" | "hlg" | "dolby_vision"));
    if ranged_without_subtitles {
        assert_eq!(
            decoded.response().playlist_url,
            format!("/api/v1/hls/{}/master.m3u8", decoded.response().session_id),
            "{mode:?} opens on the master"
        );
    } else if !native {
        assert_eq!(
            decoded.response().playlist_url,
            format!("/api/v1/hls/{}/index.m3u8", decoded.response().session_id),
            "{mode:?} keeps the media playlist"
        );
    }
    for h2 in [false, true] {
        if ranged_without_subtitles {
            actual_master_declares_the_range_without_subtitles(
                address,
                h2,
                &url,
                &fixture,
                &mut recipe,
                mode,
            )
            .await;
        }
        recipe["resource"] = json!(if native { "video.m3u8" } else { "index.m3u8" });
        let response = actual_resource_request(
            address,
            h2,
            &url,
            fixture.headers.clone(),
            serde_json::to_vec(&recipe).expect("request"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["cinemashare-session-id"],
            decoded.response().session_id
        );
        assert_eq!(
            response.headers()["cinemashare-incarnation-id"],
            decoded.incarnation_id().to_string()
        );
        assert_eq!(
            response.headers()["cinemashare-reference"],
            serde_json::to_string(&fixture.reference).expect("full ref")
        );
        let playlist = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("real playlist bytes");
        plurx_core::sharing_resources::validate_sharing_playlist(
            &plurx_core::sharing_resources::SharingHlsResource::parse(if native {
                "video.m3u8"
            } else {
                "index.m3u8"
            })
            .expect("path"),
            &playlist,
        )
        .expect("closed actual playlist");
        let playlist = std::str::from_utf8(&playlist).expect("playlist text");
        let segment = playlist
            .lines()
            .find(|line| !line.starts_with('#') && !line.is_empty())
            .expect("real media URI");
        for resource in ["init.mp4", segment] {
            recipe["resource"] = json!(resource);
            let response = actual_resource_request(
                address,
                h2,
                &url,
                fixture.headers.clone(),
                serde_json::to_vec(&recipe).expect("request"),
            )
            .await;
            if response.status() != StatusCode::OK {
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 128 * 1024)
                    .await
                    .expect("bounded failed resource body");
                eprintln!("Source failed resource diagnostic begins: resource={resource} h2={h2} status={status} body={}", String::from_utf8_lossy(&body));
                let retained = tokio::time::timeout(
                    Duration::from_secs(2),
                    fixture
                        .state
                        .transcode
                        .hls_session_status(&decoded.response().session_id),
                )
                .await;
                let retained = match retained {
                    Ok(value) => {
                        serde_json::to_value(value).expect("retained HLS diagnostic serialization")
                    }
                    Err(_) => json!({"diagnostic_timeout":"retained_status"}),
                };
                eprintln!("Source retained diagnostic completed: {retained}");
                let members = tokio::time::timeout(
                    Duration::from_secs(2),
                    fixture
                        .state
                        .cluster
                        .test_membership()
                        .observe_source_authority(),
                )
                .await;
                panic!("actual Source resource {resource} h2={h2} refused: {status}; body={}; retained={retained:?}; current_member_floor={:?}",
                        String::from_utf8_lossy(&body), members.as_ref().map(|value| value.as_ref().map(|observation| observation.is_some())));
            }
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cinemashare-resource"], resource);
            let len = response.headers()["content-length"]
                .to_str()
                .expect("len")
                .parse::<usize>()
                .expect("exact len");
            let etag = response.headers()["etag"].clone();
            let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
                .await
                .expect("actual streamed file bytes");
            assert_eq!(bytes.len(), len);
            assert!(bytes.len() > 8);
            if matches!(mode, SourceFixtureMode::RangeCopy) && resource == segment {
                let mut partial = recipe.clone();
                partial["range"] = json!({"start": 3, "end": 7});
                let reply = actual_resource_request(
                    address,
                    h2,
                    &url,
                    fixture.headers.clone(),
                    serde_json::to_vec(&partial).expect("range request"),
                )
                .await;
                assert_eq!(reply.status(), StatusCode::PARTIAL_CONTENT);
                assert_eq!(reply.headers()["etag"], etag);
                assert_eq!(reply.headers()["content-range"], format!("bytes 3-7/{len}"));
                assert_eq!(reply.headers()["content-length"], "5");
                let part = axum::body::to_bytes(reply.into_body(), 5)
                    .await
                    .expect("range bytes");
                assert_eq!(part.as_ref(), &bytes[3..8]);
            }
            if (dolby_vision || base_copy) && resource == "init.mp4" {
                delivered_init = Some(bytes.to_vec());
            }
            if base_copy && resource == "init.mp4" {
                assert!(
                    !bytes
                        .windows(4)
                        .any(|part| part == b"dvvC" || part == b"dvcC" || part == b"dby1"),
                    "{mode:?} delivers the HDR10 base with no Dolby Vision record"
                );
            }
            if (dolby_vision || base_copy) && resource != "init.mp4" {
                // Walk every video sample's length-prefixed NAL units: a Dolby
                // Vision copy carries exactly one RPU per sample, and it says
                // Profile 8 (for the conversion, the rewritten Profile 7 RPU);
                // the base carries none.
                let init = delivered_init.as_ref().expect("init precedes media");
                let rpus_per_sample = delivered_rpus(init, &bytes);
                assert!(!rpus_per_sample.is_empty(), "{mode:?} segment has samples");
                for rpus in &rpus_per_sample {
                    if dolby_vision {
                        assert_eq!(rpus.len(), 1, "{mode:?}: one RPU per sample");
                        let rpu =
                            dolby_vision::rpu::dovi_rpu::DoviRpu::parse_unspec62_nalu(&rpus[0])
                                .expect("a parseable delivered RPU");
                        assert_eq!(rpu.dovi_profile, 8, "{mode:?} delivers Profile 8 RPUs");
                        assert!(
                            rpu.el_type.is_none(),
                            "Profile 8.1 has no enhancement layer"
                        );
                    } else {
                        assert!(rpus.is_empty(), "{mode:?}: the base carries no RPU");
                    }
                }
            }
            if dolby_vision && resource == "init.mp4" {
                let mut reader = plurx_core::fmp4::FragmentReader::new();
                reader.push(&bytes);
                let Some(plurx_core::fmp4::Unit::Init(init)) =
                    reader.next_unit().expect("delivered init")
                else {
                    panic!("a delivered init");
                };
                let record = plurx_core::fmp4::dolby_vision_record(&init)
                    .expect("readable Dolby Vision record")
                    .expect("the delivered init declares Dolby Vision");
                assert_eq!(record.profile, 8, "{mode:?} delivers Profile 8");
                assert_eq!(record.bl_signal_compatibility_id, 1);
                assert!(!record.el_present);
                assert!(
                    bytes.windows(4).any(|part| part == b"dvvC"),
                    "Profile 8 is declared in dvvC"
                );
            }
            assert!(
                bytes.windows(4).any(|part| part
                    == if resource == "init.mp4" {
                        b"ftyp"
                    } else {
                        b"moof"
                    }),
                "actual FFmpeg MP4 object"
            );
        }
        if native {
            for resource in [
                "master.m3u8?subtitle=0",
                "subs/0/index.m3u8",
                "subs/0/seg00000.vtt",
                "subs/1/index.m3u8",
                "subs/1/seg00000.vtt",
            ] {
                recipe["resource"] = json!(resource);
                let response = actual_resource_request(
                    address,
                    h2,
                    &url,
                    fixture.headers.clone(),
                    serde_json::to_vec(&recipe).expect("native request"),
                )
                .await;
                if response.status() != StatusCode::OK {
                    let status = response.status();
                    let body = tokio::time::timeout(
                        Duration::from_secs(2),
                        axum::body::to_bytes(response.into_body(), 128 * 1024),
                    )
                    .await;
                    let body = match body {
                        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                        Ok(Err(error)) => format!("native failure body read failed: {error}"),
                        Err(_) => "native failure body exceeded the 2s diagnostic bound".to_owned(),
                    };
                    let retained = tokio::time::timeout(
                        Duration::from_secs(2),
                        fixture
                            .state
                            .transcode
                            .hls_session_status(&decoded.response().session_id),
                    )
                    .await;
                    let retained = match retained {
                        Ok(value) => {
                            serde_json::to_value(value).expect("retained native HLS diagnostic")
                        }
                        Err(_) => json!({"diagnostic_timeout":"retained_status"}),
                    };
                    let task = fixture_start_diagnostic(
                        &fixture.state,
                        &fixture.headers,
                        &fixture.request,
                        fixture.reference.item_id.as_str(),
                        fixture.reference.file_id.as_str(),
                    );
                    let members = tokio::time::timeout(
                        Duration::from_secs(2),
                        fixture.state.cluster.source_members().observe(),
                    )
                    .await;
                    panic!(
                        "actual native Source resource {resource} h2={h2} refused: {status}; body={}; retained={retained}; task={task}; current_member_floor={:?}",
                        body,
                        members.as_ref().map(|value| value.as_ref().map(|observation| observation.is_some())),
                    );
                }
                assert_eq!(response.status(), StatusCode::OK, "native {resource}");
                assert_eq!(response.headers()["cinemashare-resource"], resource);
                let mime = response.headers()["content-type"]
                    .to_str()
                    .expect("actual MIME")
                    .to_owned();
                let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
                    .await
                    .expect("actual native bytes");
                if resource.ends_with(".vtt") {
                    assert_eq!(mime, "text/vtt");
                    let text = std::str::from_utf8(&bytes).expect("actual VTT UTF8");
                    assert!(text.starts_with("WEBVTT"));
                    assert!(text.contains("X-TIMESTAMP-MAP"));
                    assert!(text.contains(if resource.starts_with("subs/1/") {
                        "Alternative HTTP Source caption"
                    } else {
                        "Actual HTTP Source caption"
                    }));
                } else {
                    if resource.starts_with("master.") {
                        assert!(
                            std::str::from_utf8(&bytes)
                                .expect("actual master")
                                .contains("subs/1/index.m3u8"),
                            "wrong selected track exists and is actually advertised"
                        );
                        if matches!(mode, SourceFixtureMode::NativeHdr10Copy) {
                            assert!(
                                std::str::from_utf8(&bytes)
                                    .expect("actual master")
                                    .contains("VIDEO-RANGE=PQ"),
                                "an HDR10 copy beside native subtitles declares its range"
                            );
                        }
                    }
                    assert_eq!(mime, "application/vnd.apple.mpegurl");
                    plurx_core::sharing_resources::validate_sharing_playlist(
                        &plurx_core::sharing_resources::SharingHlsResource::parse(resource)
                            .expect("closed native path"),
                        &bytes,
                    )
                    .expect("closed actual native playlist");
                }
            }
            for resource in [
                "master.m3u8?subtitle=1",
                "subs/2/index.m3u8",
                "subs/2/seg00000.vtt",
            ] {
                recipe["resource"] = json!(resource);
                assert_eq!(
                    actual_resource_request(
                        address,
                        h2,
                        &url,
                        fixture.headers.clone(),
                        serde_json::to_vec(&recipe).expect("wrong frozen selector")
                    )
                    .await
                    .status(),
                    StatusCode::UNPROCESSABLE_ENTITY
                );
            }
        }
        recipe["resource"] = json!("../init.mp4");
        assert_eq!(
            actual_resource_request(
                address,
                h2,
                &url,
                fixture.headers.clone(),
                serde_json::to_vec(&recipe).expect("bad URI")
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("entry")
        .first()
        .cloned()
        .expect("entry");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("owner");
    if native {
        actual_vtt_writer_end(&fixture, &entry, &owned, &recipe, &request).await;
    }
    tokio::time::timeout(Duration::from_secs(15), owned.actor.retire_for_test())
        .await
        .expect("actual bodies/writers settle")
        .expect("retirement");
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    let _ = stop.send(());
    server.await.expect("server").expect("shutdown");
    drop(owned);
    fixture.shutdown().await;
}
/// `sharing_source_http_dolby_vision_master_declares_supplemental_codecs_without_subtitles`
/// (T2.2), run inside the HDR10 encode and Dolby Vision copy fixtures: the master a
/// subtitle-less session opens on admits no subtitle group and declares the
/// delivered range and, for Dolby Vision, the enhanced codec.
async fn actual_master_declares_the_range_without_subtitles(
    address: std::net::SocketAddr,
    h2: bool,
    url: &str,
    fixture: &RealSourceStartFixture,
    recipe: &mut Value,
    mode: SourceFixtureMode,
) {
    recipe["resource"] = json!("master.m3u8");
    let response = actual_resource_request(
        address,
        h2,
        url,
        fixture.headers.clone(),
        serde_json::to_vec(&recipe).expect("master request"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "{mode:?} master h2={h2}");
    assert_eq!(
        response.headers()["content-type"],
        "application/vnd.apple.mpegurl"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("actual master bytes");
    plurx_core::sharing_resources::validate_sharing_playlist(
        &plurx_core::sharing_resources::SharingHlsResource::parse("master.m3u8")
            .expect("master path"),
        &bytes,
    )
    .expect("closed actual master");
    let master = std::str::from_utf8(&bytes).expect("master text");
    assert!(master.contains("VIDEO-RANGE=PQ"), "{mode:?}: {master}");
    assert!(
        !master.contains("TYPE=SUBTITLES") && !master.contains("SUBTITLES=\"subs\""),
        "{mode:?} admits no subtitle group: {master}"
    );
    assert!(master.ends_with("index.m3u8\n"), "{mode:?}: {master}");
    if matches!(
        mode,
        SourceFixtureMode::DolbyVisionPreserved | SourceFixtureMode::DolbyVisionConverted
    ) {
        assert!(
            master.starts_with("#EXTM3U\n#EXT-X-VERSION:10\n"),
            "{master}"
        );
        assert!(
            master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08."),
            "{mode:?} declares Profile 8 Dolby Vision: {master}"
        );
    } else {
        assert!(
            !master.contains("SUPPLEMENTAL-CODECS"),
            "{mode:?}: {master}"
        );
    }
}
async fn actual_vtt_writer_end(
    fixture: &RealSourceStartFixture,
    entry: &std::sync::Arc<SourceStartEntry>,
    owned: &SourceStartOwned,
    recipe: &Value,
    request_id: &str,
) {
    use std::{
        sync::{atomic::Ordering, Arc},
        time::Duration,
    };
    let probe = Arc::new(AcceptedWriterProbe::default());
    probe.gate.store(true, Ordering::SeqCst);
    probe.vtt.store(true, Ordering::SeqCst);
    *probe.actor.lock().expect("actual actor") = Some(owned.actor.clone());
    let (capture, captured) = tokio::sync::oneshot::channel();
    let capture = Arc::new(std::sync::Mutex::new(Some(capture)));
    let app = super::super::sharing::peer_router((*fixture.state).clone()).layer(
        axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let capture = Arc::clone(&capture);
                async move {
                    if request.uri().path().ends_with("/resources") {
                        capture
                            .lock()
                            .expect("capture")
                            .take()
                            .expect("one actual VTT")
                            .send(
                                request
                                    .extensions()
                                    .get::<crate::SharingConnectionCancellation>()
                                    .expect("actual accepted transport")
                                    .clone(),
                            )
                            .ok();
                    }
                    next.run(request).await
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("VTT listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        GatedStartListener {
            listener,
            probe: Arc::clone(&probe),
        },
        app,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let path = format!(
        "/sharing/v1/items/{}/files/{}/sessions/{request_id}",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let mut recipe = recipe.clone();
    recipe["resource"] = json!("subs/0/seg00000.vtt");
    let socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("real VTT TCP");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("actual H2");
    let driver = tokio::spawn(driver);
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("http://fixture{path}/resources"))
        .body(axum::body::Body::from(
            serde_json::to_vec(&recipe).expect("actual VTT request"),
        ))
        .expect("request");
    *request.headers_mut() = fixture.headers.clone();
    let mut send = tokio::spawn(async move { sender.send_request(request).await });
    let connection = captured.await.expect("actual accepted VTT connection");
    // Keep the same marker and deadline, but observe the real request instead
    // of treating every failed response/transport as an unobserved DATA wait.
    let marker_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut received: Option<hyper::Response<hyper::body::Incoming>> = None;
    let mut send_completed = false;
    let marker = tokio::time::timeout_at(marker_deadline, async {
        while !probe.blocked.load(Ordering::SeqCst) {
            tokio::select! {
                result = &mut send, if !send_completed => {
                    send_completed = true;
                    let response = match result {
                        Ok(Ok(response)) => response,
                        Ok(Err(error)) => panic!(
                            "actual VTT request failed before DATA: {error}; task={}; actor_settlement={:?}; connection_closed={}",
                            fixture_task_diagnostic(entry), owned.actor.settlement_status(), connection.closed().is_closed_for_test(),
                        ),
                        Err(error) => panic!(
                            "actual VTT request task failed before DATA: {error}; task={}; actor_settlement={:?}",
                            fixture_task_diagnostic(entry), owned.actor.settlement_status(),
                        ),
                    };
                    if response.status() != StatusCode::OK {
                        let status = response.status();
                        eprintln!("actual VTT refused before DATA: {status}; task={}", fixture_task_diagnostic(entry));
                        let body = tokio::time::timeout_at(
                            marker_deadline,
                            axum::body::to_bytes(axum::body::Body::new(response.into_body()), 128 * 1024),
                        ).await;
                        let body = match body {
                            Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                            Ok(Err(error)) => format!("body read failed: {error}"),
                            Err(_) => "body did not finish within the original DATA deadline".to_owned(),
                        };
                        panic!(
                            "actual VTT refused before DATA: {status}; body={body}; task={}; actor_settlement={:?}; connection_closed={}",
                            fixture_task_diagnostic(entry), owned.actor.settlement_status(), connection.closed().is_closed_for_test(),
                        );
                    }
                    // Retain the actual successful incoming body just as the
                    // JoinHandle retained its response before diagnostics.
                    received = Some(response);
                }
                () = tokio::task::yield_now() => {}
            }
        }
    }).await;
    assert!(
        marker.is_ok(),
        "actual VTT DATA at blocked accepted writer timed out; response_status={:?}; send_completed={send_completed}; send_finished={}; task={}; actor_settlement={:?}; connection_closed={}; writer_dropped={}",
        received.as_ref().map(|response| response.status()), send.is_finished(),
        fixture_task_diagnostic(entry), owned.actor.settlement_status(), connection.closed().is_closed_for_test(), probe.dropped.load(Ordering::SeqCst),
    );
    assert!(probe.queued_start.load(Ordering::SeqCst));
    assert!(!probe.dropped.load(Ordering::SeqCst));
    assert!(!connection.closed().is_closed_for_test());
    assert_eq!(owned.actor.settlement_status(), None);
    recipe.as_object_mut().expect("recipe").remove("resource");
    let end_url = format!("http://{address}{path}/end");
    let headers = fixture.headers.clone();
    let ending = tokio::spawn(async move {
        reqwest::Client::builder()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("End client")
            .post(end_url)
            .headers(headers)
            .header("connection", "close")
            .body(serde_json::to_vec(&recipe).expect("exact End recipe"))
            .send()
            .await
            .expect("actual End response")
    });
    tokio::time::timeout(Duration::from_secs(8), connection.drain_token().cancelled())
        .await
        .expect("End requests graceful writer drain");
    assert!(!connection.closed().is_closed_for_test());
    assert_ne!(owned.actor.settlement_status(), Some(Ok(())));
    probe.gate.store(false, Ordering::SeqCst);
    probe.writer_waker.wake();
    let response = tokio::time::timeout(Duration::from_secs(15), ending)
        .await
        .expect("actual VTT writer and physical settlement")
        .expect("End task");
    let status = response.status();
    if status != StatusCode::OK {
        panic!(
            "End response {status}: {}",
            response.text().await.expect("End failure body")
        );
    }
    assert!(entry
        .ending
        .lock()
        .expect("retained actual End owner")
        .is_some());
    assert!(
        connection.closed().is_closed_for_test(),
        "actual VTT accepted writer joined before End receipt"
    );
    assert!(probe.dropped.load(Ordering::SeqCst));
    assert!(
        !probe.settled_before_drop.load(Ordering::SeqCst),
        "Source must not settle while real VTT IO is still owned"
    );
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    let receipt: Value = response.json().await.expect("actual terminal receipt");
    assert_eq!(receipt["settled"], true);
    assert_eq!(receipt["request_id"], request_id);
    assert_eq!(
        receipt["incarnation_id"],
        owned.assignment.binding().incarnation_id().to_string()
    );
    if !send_completed {
        send.abort();
        let _ = send.await;
    }
    drop(received);
    driver.abort();
    let _ = driver.await;
    let _ = stop.send(());
    server.await.expect("VTT server").expect("shutdown");
}
#[test]
fn sharing_source_first_start_refuses_foreign_predecessor_and_control_recipe_before_prepare() {
    let value = fixture();
    assert!(validate_initial_source_start(&parse(&value).expect("initial").session).is_ok());
    for (key, field) in [
        ("previous_session_id", json!(Uuid::new_v4())),
        ("control_sequence", json!(0)),
        ("reopen_reason", json!("stall")),
    ] {
        let mut unsupported = value.clone();
        unsupported["session"][key] = field;
        let input = parse(&unsupported).expect("complete recipe remains parseable for cleanup");
        assert_eq!(
            validate_initial_source_start(&input.session),
            Err(SourceStartFailure::Unsupported)
        );
        assert!(
            input
                .canonical_recipe
                .windows(key.len())
                .any(|bytes| bytes == key.as_bytes()),
            "original recipe not stripped"
        );
    }
}
#[test]
fn shared_source_range_is_closed_and_only_for_immutable_files() {
    let mut value = fixture();
    let id = "1";
    value["reference"]["item_id"] = json!(id);
    value["reference"]["file_id"] = json!(id);
    let request = value["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    value["incarnation_id"] = json!(Uuid::new_v4());
    value["session_id"] = json!(Uuid::new_v4());
    value["control_epoch"] = json!(1);
    value["resource"] = json!("seg00001.m4s");
    let parse = |value: &Value| {
        parse_resource_request(
            &serde_json::to_vec(value).expect("fixture"),
            id,
            id,
            &request,
        )
    };
    for (range, expected) in [
        (json!({"start":10,"end":null}), "bytes 10-99/100"),
        (json!({"start":23,"end":44}), "bytes 23-44/100"),
        (json!({"start":96,"end":111}), "bytes 96-99/100"),
        (json!({"start":100,"end":null}), "bytes */100"),
    ] {
        value["range"] = range;
        let parsed = parse(&value).expect("valid request");
        assert_eq!(parsed.range.expect("range").resolve(100).header(), expected);
    }
    for range in [
        json!(null),
        json!({"start":-1,"end":null}),
        json!({"start":2,"end":1}),
        json!({"start":1}),
        json!({"start":1,"end":2,"extra":1}),
    ] {
        value["range"] = range;
        assert!(parse(&value).is_err());
    }
    value["range"] = json!({"start":0,"end":null});
    value["resource"] = json!("index.m3u8");
    assert!(parse(&value).is_err());
}

#[test]
fn sharing_source_operations_close_full_recipe_lineage_resource_and_body_bounds() {
    for id in ["0", "9223372036854775807"] {
        let mut value = fixture();
        value["reference"]["item_id"] = json!(id);
        value["reference"]["file_id"] = json!(id);
        let request = value["session"]["request_id"]
            .as_str()
            .expect("request")
            .to_owned();
        let encode = |value: &Value| serde_json::to_vec(value).expect("bounded fixture");
        assert!(parse_operation_request(&encode(&value), id, id, &request).is_ok());
        value["incarnation_id"] = json!(Uuid::new_v4());
        assert!(
            parse_operation_request(&encode(&value), id, id, &request).is_err(),
            "partial known tuple refused"
        );
        value["session_id"] = json!(Uuid::new_v4());
        value["control_epoch"] = json!(i64::MAX);
        assert!(parse_operation_request(&encode(&value), id, id, &request).is_ok());
        value["resource"] = json!("init.mp4");
        assert!(parse_resource_request(&encode(&value), id, id, &request).is_ok());
        for path in [
            "https://source/private",
            "../init.mp4",
            "%2e%2e/init.mp4",
            "/init.mp4",
            "init.mp4#fragment",
        ] {
            value["resource"] = json!(path);
            assert!(parse_resource_request(&encode(&value), id, id, &request).is_err());
        }
        value["resource"] = json!("init.mp4");
        value["control_epoch"] = json!(0);
        assert!(parse_resource_request(&encode(&value), id, id, &request).is_err());
        value["control_epoch"] = json!(1);
        value["session_id"] = json!(Uuid::nil());
        assert!(parse_resource_request(&encode(&value), id, id, &request).is_err());
        value["session_id"] = json!(Uuid::new_v4());
        value["unknown"] = json!(true);
        assert!(parse_resource_request(&encode(&value), id, id, &request).is_err());
        value.as_object_mut().expect("object").remove("unknown");
        assert!(
            parse_resource_request(&encode(&value), id, id, &Uuid::new_v4().to_string()).is_err()
        );
        let duplicate = format!(
            "{{\"resource\":\"init.mp4\",{}",
            String::from_utf8(encode(&value))
                .expect("UTF8")
                .trim_start_matches('{')
        );
        assert!(
            parse_resource_request(duplicate.as_bytes(), id, id, &request).is_err(),
            "duplicate resource refuses before authority"
        );
        assert!(parse_resource_request(&vec![b' '; 128 * 1024 + 1], id, id, &request).is_err());
        value.as_object_mut().expect("object").remove("session_id");
        value
            .as_object_mut()
            .expect("object")
            .remove("incarnation_id");
        value
            .as_object_mut()
            .expect("object")
            .remove("control_epoch");
        assert!(
            parse_resource_request(&encode(&value), id, id, &request).is_err(),
            "resource needs actual observed Source tuple"
        );
    }
}
#[test]
fn sharing_source_cleanup_hashes_are_bounded_exact_and_never_infer_missing_settlement() {
    let registry = SourceStartRegistry::default();
    let grant = Uuid::new_v4();
    let viewer = "a".repeat(64);
    let input = parse(&fixture()).expect("request");
    let (entry, _) = registry
        .register(grant, &viewer, &input, &"0".repeat(64))
        .expect("entry");
    assert!(registry
        .cleanup_entry(&"0".repeat(64), &viewer, &input)
        .is_ok());
    assert!(matches!(
        registry.cleanup_entry(&"f".repeat(64), &viewer, &input),
        Err(SourceStartFailure::Unresolved)
    ));
    assert!(matches!(
        registry.cleanup_entry(&"0".repeat(64), &"b".repeat(64), &input),
        Err(SourceStartFailure::Unresolved)
    ));
    for index in 1..8 {
        let hash = format!("{index:064x}");
        assert!(registry
            .current_entry(grant, &hash, &viewer, &input)
            .is_ok());
    }
    assert!(matches!(
        registry.current_entry(grant, &format!("{:064x}", 8), &viewer, &input),
        Err(SourceStartFailure::Capacity)
    ));
    assert!(
        registry
            .current_entry(grant, &"0".repeat(64), &viewer, &input)
            .is_ok(),
        "repeat remembered hash does not consume capacity"
    );
    assert!(!entry.actual_settled());
    assert!(entry.published.lock().expect("published").is_none());
    assert!(
        SourceStartRegistry::default()
            .cleanup_entry(&"0".repeat(64), &viewer, &input)
            .is_err(),
        "restart absence stays unresolved"
    );
    assert_eq!(registry.settled.lock().expect("cache").len(), 0);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_incomplete_h2_and_owned_read_join_before_end_receipt() {
    Box::pin(actual_source_read_join()).await;
}
async fn actual_source_read_join() {
    use std::{
        sync::{atomic::Ordering, Arc},
        time::{Duration, Instant},
    };
    let fixture = real_source_start_fixture().await;
    let response = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect("actual Source Start");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("real full DTO");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict actual Start");
    let mut request: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request_id = request["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    request["incarnation_id"] = json!(decoded.incarnation_id());
    request["session_id"] = json!(decoded.response().session_id);
    request["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    let known_body = serde_json::to_vec(&request).expect("known full recipe");
    request["resource"] = json!("init.mp4");
    let resource_body = serde_json::to_vec(&request).expect("resource request");
    let read_gate = Arc::new(SourceReadJobGate::default());
    let io_probe = Arc::new(AcceptedWriterProbe::default());
    let (capture, captured) = tokio::sync::oneshot::channel();
    let capture = Arc::new(std::sync::Mutex::new(Some(capture)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let app = super::super::sharing::peer_router((*fixture.state).clone())
        .layer(axum::Extension(Arc::clone(&read_gate)))
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let capture = Arc::clone(&capture);
                async move {
                    if request.uri().path().ends_with("/resources") {
                        let connection = request
                            .extensions()
                            .get::<crate::SharingConnectionCancellation>()
                            .expect("actual connection")
                            .clone();
                        capture
                            .lock()
                            .expect("capture")
                            .take()
                            .expect("one resource")
                            .send(connection)
                            .ok();
                    }
                    next.run(request).await
                }
            },
        ));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        GatedStartListener {
            listener,
            probe: Arc::clone(&io_probe),
        },
        app,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let socket = tokio::net::TcpStream::connect(address).await.expect("TCP");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("real H2");
    let driver = tokio::spawn(driver);
    let path = format!(
        "/sharing/v1/items/{}/files/{}/sessions/{request_id}",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("http://fixture{path}/resources"))
        .body(axum::body::Body::from(resource_body))
        .expect("H2 request");
    *request.headers_mut() = fixture.headers.clone();
    let send = tokio::spawn(async move { sender.send_request(request).await });
    let connection = captured.await.expect("accepted resource connection");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !read_gate.entered.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual blocking read is running");
    let response = tokio::time::timeout(Duration::from_secs(5), send)
        .await
        .expect("H2 response headers")
        .expect("send task")
        .expect("actual response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cinemashare-resource"], "init.mp4");
    assert_eq!(response.headers()["cinemashare-request-id"], request_id);
    assert_eq!(response.headers()["content-type"], "video/mp4");
    assert!(!connection.closed().is_closed_for_test());
    assert!(!read_gate.complete.load(Ordering::SeqCst));
    assert!(!read_gate.file_closed.load(Ordering::SeqCst));
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("entry")
        .first()
        .cloned()
        .expect("actual owner");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("owner");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("End client");
    let end_url = format!("http://{address}{path}/end");
    let headers = fixture.headers.clone();
    let ending = tokio::spawn(async move {
        client
            .post(end_url)
            .headers(headers)
            .header("connection", "close")
            .body(known_body)
            .send()
            .await
            .expect("actual End")
            .bytes()
            .await
            .expect("receipt")
    });
    tokio::time::timeout(Duration::from_secs(10), connection.closed().wait())
        .await
        .expect("actual incomplete H2 connection closed");
    assert!(
        io_probe.dropped.load(Ordering::SeqCst),
        "accepted IO dropped before closure receipt"
    );
    assert!(
        !read_gate.complete.load(Ordering::SeqCst),
        "owned physical read is still parked"
    );
    assert!(
        !read_gate.file_closed.load(Ordering::SeqCst),
        "actual FD remains owned by read job"
    );
    assert_eq!(
        owned.actor.settlement_status(),
        None,
        "writer close alone cannot settle a live read job"
    );
    assert!(!ending.is_finished());
    drop(response);
    read_gate.release();
    let receipt = tokio::time::timeout(Duration::from_secs(15), ending)
        .await
        .expect("read/FD/writer joined")
        .expect("End owner");
    let receipt: Value = serde_json::from_slice(&receipt).expect("terminal receipt");
    assert_eq!(receipt["state"], "settled");
    assert_eq!(receipt["settled"], true);
    assert!(read_gate.complete.load(Ordering::SeqCst));
    assert!(read_gate.file_closed.load(Ordering::SeqCst));
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    driver.abort();
    let _ = driver.await;
    let _ = stop.send(());
    server.await.expect("server").expect("shutdown");
    drop(owned);
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_live_media_body_stops_on_revocation() {
    Box::pin(actual_source_media_revocation()).await;
}
/// The one body that keeps producing bytes after its handler returns keeps
/// its authority monitor, and replicated revocation still reaches it.
async fn actual_source_media_revocation() {
    use std::{
        sync::{atomic::Ordering, Arc},
        time::{Duration, Instant},
    };
    let fixture = real_source_start_fixture().await;
    let response = fixture_start(
        axum::extract::State((*fixture.state).clone()),
        fixture.headers.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    )
    .await
    .expect("actual Source Start");
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("real full DTO");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("strict actual Start");
    let mut request: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request_id = request["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    request["incarnation_id"] = json!(decoded.incarnation_id());
    request["session_id"] = json!(decoded.response().session_id);
    request["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("control")
            .control_epoch
    );
    request["resource"] = json!("init.mp4");
    let resource_body = serde_json::to_vec(&request).expect("resource request");
    let read_gate = Arc::new(SourceReadJobGate::default());
    let io_probe = Arc::new(AcceptedWriterProbe::default());
    let (capture, captured) = tokio::sync::oneshot::channel();
    let capture = Arc::new(std::sync::Mutex::new(Some(capture)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let app = super::super::sharing::peer_router((*fixture.state).clone())
        .layer(axum::Extension(Arc::clone(&read_gate)))
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let capture = Arc::clone(&capture);
                async move {
                    if request.uri().path().ends_with("/resources") {
                        let connection = request
                            .extensions()
                            .get::<crate::SharingConnectionCancellation>()
                            .expect("actual connection")
                            .clone();
                        capture
                            .lock()
                            .expect("capture")
                            .take()
                            .expect("one resource")
                            .send(connection)
                            .ok();
                    }
                    next.run(request).await
                }
            },
        ));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        GatedStartListener {
            listener,
            probe: Arc::clone(&io_probe),
        },
        app,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let socket = tokio::net::TcpStream::connect(address).await.expect("TCP");
    let (mut sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("real H2");
    let driver = tokio::spawn(driver);
    let path = format!(
        "/sharing/v1/items/{}/files/{}/sessions/{request_id}",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("http://fixture{path}/resources"))
        .body(axum::body::Body::from(resource_body))
        .expect("H2 request");
    *request.headers_mut() = fixture.headers.clone();
    let send = tokio::spawn(async move { sender.send_request(request).await });
    let connection = captured.await.expect("accepted resource connection");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !read_gate.entered.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual blocking read is running");
    let response = tokio::time::timeout(Duration::from_secs(5), send)
        .await
        .expect("H2 response headers")
        .expect("send task")
        .expect("actual response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cinemashare-resource"], "init.mp4");
    assert_eq!(response.headers()["cinemashare-request-id"], request_id);
    assert_eq!(response.headers()["content-type"], "video/mp4");
    assert!(!connection.closed().is_closed_for_test());
    assert!(!read_gate.complete.load(Ordering::SeqCst));
    assert!(!read_gate.file_closed.load(Ordering::SeqCst));
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("entry")
        .first()
        .cloned()
        .expect("actual owner");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("owner");
    fixture
        .state
        .store
        .revoke_share(fixture.grant, crate::state::clock_ms())
        .await
        .expect("actual grant revoke");
    tokio::time::timeout(Duration::from_secs(5), connection.0.cancelled())
        .await
        .expect("revocation closes the live media body's transport");
    tokio::time::timeout(Duration::from_secs(10), connection.closed().wait())
        .await
        .expect("accepted writer dropped");
    drop(response);
    read_gate.release();
    let actor = owned.actor.clone();
    let _ = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::spawn(async move { actor.retire_for_test().await }),
    )
    .await;
    driver.abort();
    let _ = driver.await;
    let _ = stop.send(());
    server.await.expect("server").expect("shutdown");
    drop(owned);
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sharing_source_http_fixture_uses_actual_startup_factory_and_full_current_file_reference() {
    let fixture = real_source_start_fixture().await;
    let (_, grant) = current_reference(&fixture.state, &fixture.headers, &fixture.reference)
        .await
        .expect("actual authenticated tuple");
    assert_eq!(grant, fixture.grant);
    let input = parse_start_request(
        &fixture.request,
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str(),
    )
    .expect("complete canonical actual request");
    assert!(input.reference == fixture.reference);
    let mut stale = fixture.reference.clone();
    stale.revision = plurx_core::sharing_catalogue_details::FileRevision::parse(&"f".repeat(64))
        .expect("revision");
    assert!(current_reference(&fixture.state, &fixture.headers, &stale)
        .await
        .is_err());
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_genuine_invitation_replays_actual_claim_and_selected_identity() {
    Box::pin(actual_source_genuine_invitation()).await;
}
async fn actual_source_genuine_invitation() {
    use plurx_core::sharing::{
        secret_hash, ClaimOutcome, Endpoint, GrantState, Invitation, SecretDomain, ShareClaim,
    };
    let recipient = Uuid::new_v4();
    let fixture =
        real_source_start_fixture_with(SourceFixtureMode::RangeCopy, Some(recipient)).await;
    assert_eq!(fixture.state.node_id, fixture.selected.identity.node_id);
    let tls = plurx_core::sharing_tls::LiveNodeTls::open(
        &fixture._directory.path().join("actual-peer-tls"),
        crate::state::clock_ms() / 1000,
    )
    .expect("actual production TLS key");
    let (pin, _) = tls.status().expect("actual SPKI");
    let endpoint = Endpoint {
        ipv4: "100.127.89.2".parse().expect("bounded endpoint"),
        ipv6: None,
        ts_fqdn: "source.fixture.ts.net".into(),
        port: 32443,
        spki_sha256: pin,
    };
    // This verifies the real invitation credential and TLS key material;
    // an actual pinned network exchange belongs to the separate CGNAT drill.
    let invitation = fixture
        .invitation_for(endpoint.clone())
        .expect("actual invitation");
    let blob = invitation.encode().expect("real bootstrap blob");
    let parsed = Invitation::parse(&blob).expect("closed actual invitation");
    assert_eq!(parsed.identity.server_id, fixture.reference.server_id);
    assert_eq!(
        parsed.identity.catalogue_epoch,
        fixture.reference.catalogue_epoch
    );
    assert_eq!(parsed.endpoints, vec![endpoint]);
    let secret = plurx_core::secrets::Secret::from_cleartext(
        fixture
            .headers
            .get("authorization")
            .expect("actual grant credential")
            .to_str()
            .expect("closed header")
            .strip_prefix("CinemaShare ")
            .expect("actual scheme"),
    );
    let grant_hash = secret_hash(SecretDomain::Grant, &secret);
    let status = fixture
        .state
        .store
        .sharing_grant_status(&grant_hash)
        .await
        .expect("actual credential status")
        .expect("actual active claim");
    assert_eq!(status.invitation_id, parsed.id);
    assert_eq!(status.grant.id, fixture.grant);
    assert_eq!(status.grant.recipient_server_id, recipient);
    assert_eq!(status.grant.state, GrantState::Active);
    let replay = fixture
        .state
        .store
        .claim_share(ShareClaim {
            invitation_id: parsed.id,
            invitation_hash: secret_hash(SecretDomain::Invitation, &parsed.secret),
            claim_id: status.claim_id,
            grant_id: status.grant.id,
            recipient_server_id: recipient,
            recipient_name: status.recipient_name.clone(),
            credential_hash: grant_hash,
            now_ms: crate::state::clock_ms(),
        })
        .await
        .expect("real original claim replay");
    assert!(
        matches!(replay,ClaimOutcome::Replay(grant) if grant==status.grant),
        "bootstrap secret must match the actual consumed invitation and unchanged approved grant"
    );
    fixture.shutdown().await;
}
/// The owner process restarts under a live Source playback. The new process
/// has no entry for it and a new driver registry boot, so the receiver's End
/// was refused as retryable forever and the binding stayed held against the
/// grant (a Source owner, 2026-11-27). It now settles from the durable rows: the
/// binding releases, the session ends, and a replay gets the same receipt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_end_after_owner_restart_settles_the_superseded_incarnation() {
    Box::pin(actual_source_end_after_owner_restart()).await;
}
async fn actual_source_end_after_owner_restart() {
    use std::time::Duration;
    let fixture = real_source_start_fixture().await;
    let serve = |state: crate::state::AppState| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("actual private listener");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(crate::serve_http(
            listener,
            super::super::sharing::peer_router(state),
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        (address, stop, server)
    };
    let sessions = |address: std::net::SocketAddr| {
        format!(
            "http://{address}/sharing/v1/items/{}/files/{}/sessions",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        )
    };
    let (address, stop, server) = Box::pin(serve((*fixture.state).clone())).await;
    let started = Box::pin(actual_resource_request(
        address,
        true,
        &sessions(address),
        fixture.headers.clone(),
        fixture.request.clone(),
    ))
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    let start_bytes = axum::body::to_bytes(started.into_body(), 4 * 1024 * 1024)
        .await
        .expect("actual full Source envelope");
    let decoded = super::super::decode_source_start_response(&start_bytes, &fixture.reference)
        .expect("actual full strict Start");
    assert_eq!(fixture.held_source_bindings().await, 1);
    // The owner process dies: its listener and every connection go.
    let _ = stop.send(());
    let _ = server.await;
    let restarted = Box::pin(fixture.restarted_state()).await;
    assert_eq!(restarted.source_http_starts.live_entries(), 0);
    // The forwarded gate: only the exact signed authority for this node's
    // superseded boot passes; any other field keeps it fail-closed.
    let found = super::superseded::lookup(&restarted, None, None, 4)
        .await
        .expect("durable lookup");
    assert_eq!(found.len(), 1, "the dead boot's held incarnation");
    let found = &found[0];
    assert_eq!(
        found.dead_boot(),
        fixture.state.sharing.accepted_drivers.boot_id()
    );
    let binding = found.assignment().binding();
    let wire = forwarding::ForwardAuthority {
        credential_hash: found.initial_credential_hash().to_owned(),
        principal: binding.principal().clone(),
        owner_node_id: restarted.node_id.clone(),
        incarnation_id: binding.incarnation_id(),
        dispatch_generation: 1,
        expected_registry_boot: found.dead_boot(),
        reference: fixture.reference.clone(),
        request_id: binding.request_id().parse().expect("request uuid"),
        request_fingerprint: binding.request_fingerprint().to_owned(),
        playback_id: binding.playback_id().to_owned(),
        owner_identity: found.assignment().custody_identity(),
        cleanup_only: true,
    };
    assert!(super::superseded::forwarded(&restarted, &wire)
        .await
        .is_some());
    let refused = |change: fn(&mut forwarding::ForwardAuthority, Uuid)| {
        let mut wire = wire.clone();
        change(&mut wire, restarted.sharing.accepted_drivers.boot_id());
        wire
    };
    for wire in [
        refused(|wire, current| wire.expected_registry_boot = current),
        refused(|wire, _| wire.expected_registry_boot = Uuid::new_v4()),
        refused(|wire, _| wire.owner_node_id = "another-node".into()),
        refused(|wire, _| wire.owner_identity = "e".repeat(64)),
        refused(|wire, _| wire.incarnation_id = Uuid::new_v4()),
        refused(|wire, _| wire.request_fingerprint = "f".repeat(64)),
    ] {
        assert!(super::superseded::forwarded(&restarted, &wire)
            .await
            .is_none());
    }
    let (address, stop, server) = Box::pin(serve((*restarted).clone())).await;
    let recipe: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request = recipe["session"]["request_id"].as_str().expect("request");
    let end = format!("{}/{request}/end", sessions(address));
    // The receiver's first Start is delivered again, late. The older claim
    // still holds the request, so this process owns nothing for it and must
    // not answer the End from its own failed attempt.
    let late = Box::pin(actual_resource_request(
        address,
        true,
        &sessions(address),
        fixture.headers.clone(),
        fixture.request.clone(),
    ))
    .await;
    assert!(!late.status().is_success(), "{}", late.status());
    drop(late);
    assert_eq!(fixture.held_source_bindings().await, 1);
    // A receiver that received the Start names its lineage on End and
    // accepts only a receipt that echoes it.
    let control_epoch = decoded
        .response()
        .control
        .as_ref()
        .expect("actual control")
        .control_epoch;
    let mut known = recipe.clone();
    known["incarnation_id"] = json!(decoded.incarnation_id());
    known["session_id"] = json!(decoded.response().session_id);
    known["control_epoch"] = json!(control_epoch);
    let mut other = known.clone();
    other["session_id"] = json!(Uuid::new_v4());
    let conflict = Box::pin(actual_resource_request(
        address,
        true,
        &end,
        fixture.headers.clone(),
        serde_json::to_vec(&other).expect("other lineage"),
    ))
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let known = serde_json::to_vec(&known).expect("known lineage");
    let status = Box::pin(actual_resource_request(
        address,
        true,
        &format!("{}/{request}/status", sessions(address)),
        fixture.headers.clone(),
        known.clone(),
    ))
    .await;
    assert_eq!(status.status(), StatusCode::SERVICE_UNAVAILABLE);
    if !cfg!(any(target_os = "linux", windows)) {
        let response = Box::pin(actual_resource_request(
            address,
            true,
            &end,
            fixture.headers.clone(),
            known.clone(),
        ))
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(fixture.held_source_bindings().await, 1);
        let status = Box::pin(actual_resource_request(
            address,
            true,
            &format!("{}/{request}/status", sessions(address)),
            fixture.headers.clone(),
            known.clone(),
        ))
        .await;
        assert_eq!(status.status(), StatusCode::SERVICE_UNAVAILABLE);
        let ledger = restarted
            .store
            .source_ingress_custody(found.assignment())
            .await
            .expect("refused local cleanup ledger")
            .expect("exact Source ledger");
        assert!(!ledger.state.is_sealed());
    } else {
        let mut receipts = Vec::new();
        // The receiver keeps retrying End. Before the fix every attempt was 503.
        for _ in 0..20 {
            let response = Box::pin(actual_resource_request(
                address,
                true,
                &end,
                fixture.headers.clone(),
                known.clone(),
            ))
            .await;
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
                .await
                .expect("End body");
            if status == StatusCode::OK {
                receipts.push(serde_json::from_slice::<Value>(&bytes).expect("End receipt"));
                if receipts.len() == 2 {
                    break;
                }
                continue;
            }
            assert_eq!(
                status,
                StatusCode::SERVICE_UNAVAILABLE,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert_eq!(
            receipts.len(),
            2,
            "End across the owner restart must settle, not retry forever"
        );
        assert_eq!(
            receipts[0], receipts[1],
            "an exact replay keeps its receipt"
        );
        let receipt = &receipts[0];
        assert_eq!(receipt["settled"], json!(true));
        assert_eq!(receipt["state"], json!("settled"));
        assert_eq!(receipt["incarnation_id"], json!(decoded.incarnation_id()));
        assert_eq!(receipt["reference"], json!(fixture.reference));
        assert_eq!(receipt["request_id"], json!(request));
        assert_eq!(receipt["session_id"], json!(decoded.response().session_id));
        assert_eq!(receipt["control_epoch"], json!(control_epoch));
        assert_eq!(
            fixture.held_source_bindings().await,
            0,
            "the grant's occupancy is released"
        );
        assert_eq!(fixture.active_source_sessions().await, 0);
        assert!(super::superseded::lookup(&restarted, None, None, 4)
            .await
            .expect("durable lookup")
            .is_empty());
    }
    // A request nothing here names settles as never admitted, but not when the
    // End claims a published lineage: a missing row cannot prove that ended.
    let mut unknown = recipe.clone();
    let stranger = Uuid::new_v4();
    unknown["session"]["request_id"] = json!(stranger);
    unknown["incarnation_id"] = json!(Uuid::new_v4());
    unknown["session_id"] = json!(Uuid::new_v4());
    unknown["control_epoch"] = json!(1);
    let refused = Box::pin(actual_resource_request(
        address,
        true,
        &format!("{}/{stranger}/end", sessions(address)),
        fixture.headers.clone(),
        serde_json::to_vec(&unknown).expect("unknown request"),
    ))
    .await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    let _ = stop.send(());
    let _ = server.await;
    drop(restarted);
    fixture.shutdown().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_end_retains_actual_owner_after_disconnect_and_revoke() {
    Box::pin(actual_source_http_end()).await;
}
async fn actual_source_http_end() {
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt;
    let fixture = real_source_start_fixture().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("actual private listener");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let path = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let started = client
        .post(&path)
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(fixture.request.clone())
        .send()
        .await
        .expect("actual Start");
    assert_eq!(started.status(), StatusCode::OK);
    let start_bytes = started.bytes().await.expect("actual full Source envelope");
    let decoded = super::super::decode_source_start_response(&start_bytes, &fixture.reference)
        .expect("actual full strict Start");
    let mut request: Value = serde_json::from_slice(&fixture.request).expect("recipe");
    let request_id = request["session"]["request_id"]
        .as_str()
        .expect("request")
        .to_owned();
    let operation = format!("{path}/{request_id}");
    let entry = fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("registry")
        .first()
        .cloned()
        .expect("actual entry");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual actor");
    assert_eq!(owned.actor.settlement_status(), None);
    request["incarnation_id"] = json!(decoded.incarnation_id());
    request["session_id"] = json!(decoded.response().session_id);
    request["control_epoch"] = json!(
        decoded
            .response()
            .control
            .as_ref()
            .expect("actual control")
            .control_epoch
    );
    let known_body = serde_json::to_vec(&request).expect("exact known body");
    let status = client
        .post(format!("{operation}/status"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(known_body.clone())
        .send()
        .await
        .expect("active status");
    assert_eq!(status.status(), StatusCode::OK);
    assert!(super::super::decode_source_start_response(
        &status.bytes().await.expect("active body"),
        &fixture.reference
    )
    .is_ok());
    let mut wrong = request.clone();
    wrong["session_id"] = json!(Uuid::new_v4());
    let denied = client
        .post(format!("{operation}/end"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(serde_json::to_vec(&wrong).expect("wrong known"))
        .send()
        .await
        .expect("wrong End");
    assert_eq!(denied.status(), StatusCode::CONFLICT);
    assert!(entry.ending.lock().expect("End owner").is_none());
    // Hold the actual actor guard. A returned fixture HTTP response is
    // already copied client-side and cannot keep Source body debt alive.
    let (_, held) = owned
        .actor
        .open_start_response(Instant::now() + Duration::from_secs(5))
        .await
        .expect("held actual Source Body guard");
    fixture
        .state
        .store
        .revoke_share(fixture.grant, crate::state::clock_ms())
        .await
        .expect("actual grant revoke");
    let status = client
        .post(format!("{operation}/status"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(known_body.clone())
        .send()
        .await
        .expect("cleanup status");
    assert_eq!(status.status(), StatusCode::OK);
    let facts: Value = status.json().await.expect("closed cleanup facts");
    assert!(facts.get("response").is_none());
    assert_eq!(facts["state"], json!("unresolved"));
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
        .await
        .expect("saved off");
    let denied = client
        .get(format!("http://{address}/sharing/v1/identity"))
        .header("connection", "close")
        .send()
        .await
        .expect("off identity");
    assert_eq!(denied.status(), StatusCode::SERVICE_UNAVAILABLE);
    let denied = client
        .post(format!("{operation}/status"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(known_body.clone())
        .send()
        .await
        .expect("off status");
    assert_eq!(denied.status(), StatusCode::SERVICE_UNAVAILABLE);
    let mut socket = tokio::net::TcpStream::connect(address)
        .await
        .expect("actual End TCP");
    let end_path = format!(
        "/sharing/v1/items/{}/files/{}/sessions/{request_id}/end",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let receiver = fixture.receiver_lines();
    let head=format!("POST {end_path} HTTP/1.1\r\nHost: fixture\r\nAuthorization: {}\r\nCinemaShare-Viewer: {}\r\n{receiver}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",fixture.headers.get("authorization").expect("auth").to_str().expect("text"),fixture.headers.get("cinemashare-viewer").expect("viewer").to_str().expect("text"),known_body.len());
    socket.write_all(head.as_bytes()).await.expect("End header");
    socket.write_all(&known_body).await.expect("End request");
    let end_owner = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(end) = entry.ending.lock().expect("actual End task").clone() {
                break end;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached actual End owner");
    drop(socket);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(end_owner.result.lock().expect("End result").is_none());
    assert_eq!(owned.actor.settlement_status(), None);
    drop(held);
    let receipt = end_owner
        .wait(Instant::now() + Duration::from_secs(10))
        .await
        .expect("actual terminal receipt");
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    let original = parse_start_request(
        &fixture.received(&fixture.request),
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str(),
    )
    .expect("exact original");
    let credential = super::super::sharing::credential(&fixture.headers)
        .expect("retained actually authenticated credential");
    let hash =
        plurx_core::sharing::secret_hash(plurx_core::sharing::SecretDomain::Grant, &credential);
    let (cached, new) = fixture
        .state
        .source_http_starts
        .register(
            fixture.grant,
            &viewer_hash(&fixture.headers).expect("viewer"),
            &original,
            &hash,
        )
        .expect("bookkeeping prunes only the actual settled actor");
    assert!(!new);
    assert!(std::sync::Arc::ptr_eq(&cached, &entry));
    assert!(fixture
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("active entries")
        .is_empty());
    assert_eq!(
        fixture
            .state
            .source_http_starts
            .settled
            .lock()
            .expect("settled cache")
            .len(),
        1
    );

    assert_eq!(receipt.incarnation_id, decoded.incarnation_id());
    assert_eq!(
        receipt.session_id.map(|id| id.to_string()),
        Some(decoded.response().session_id.clone())
    );
    let first = client
        .post(format!("{operation}/end"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(known_body.clone())
        .send()
        .await
        .expect("exact End ACK retry");
    assert_eq!(first.status(), StatusCode::OK);
    let first = first.bytes().await.expect("End receipt");
    assert_eq!(
        serde_json::from_slice::<Value>(&first).expect("receipt"),
        serde_json::to_value(&receipt).expect("actual stable receipt")
    );
    let second = client
        .post(format!("{operation}/end"))
        .headers(fixture.headers.clone())
        .header("connection", "close")
        .body(fixture.request.clone())
        .send()
        .await
        .expect("lost Start recipe cleanup retry");
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(second.bytes().await.expect("same actual receipt"), first);
    // The same boot drops the entry from its bounded cache, and days later
    // maintenance deletes the request row. The released binding still answers.
    fixture
        .state
        .source_http_starts
        .settled
        .lock()
        .expect("settled cache")
        .clear();
    let end = |body: Vec<u8>| {
        client
            .post(format!("{operation}/end"))
            .headers(fixture.headers.clone())
            .header("connection", "close")
            .body(body)
            .send()
    };
    let first: Value = serde_json::from_slice(&first).expect("receipt");
    // Revoking the grant cleared the stored response, so no row names the
    // session any more: an End that does not name it gets none back.
    let mut unnamed = first.clone();
    for lineage in ["session_id", "control_epoch"] {
        unnamed
            .as_object_mut()
            .expect("receipt object")
            .remove(lineage);
    }
    for row in ["kept", "pruned"] {
        if row == "pruned" {
            fixture
                .state
                .store
                .maintain_media_sessions(crate::state::clock_ms() + 3 * 24 * 60 * 60 * 1000)
                .await
                .expect("days of maintenance");
        }
        for (body, expected) in [
            (known_body.clone(), &first),
            (fixture.request.to_vec(), &unnamed),
        ] {
            let late = end(body).await.expect("late End");
            assert_eq!(late.status(), StatusCode::OK, "request row {row}");
            assert_eq!(&late.json::<Value>().await.expect("receipt"), expected);
        }
        let mut stranger = request.clone();
        stranger["incarnation_id"] = json!(Uuid::new_v4());
        let refused = end(serde_json::to_vec(&stranger).expect("other lineage"))
            .await
            .expect("other lineage");
        assert_eq!(refused.status(), StatusCode::CONFLICT, "request row {row}");
    }
    // Any other member answers it too, without asking the owner.
    let mut other = (*fixture.state).clone();
    other.node_id = "another-member".into();
    let path = operation
        .split_once("/sharing/")
        .map(|(_, path)| format!("/sharing/{path}/end"))
        .expect("operation path");
    let headers = forwarding::SourceHeaders::from(fixture.headers.clone());
    let body = axum::body::Bytes::from(known_body.clone());
    let body = ingress::receiver_effective_body(&other, &headers, &path, &body)
        .await
        .expect("the recipe an ingress routes");
    let route = resolve_forward_route(
        &other,
        &headers,
        &path,
        &body,
        &crate::SharingConnectionCancellation::new(),
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .await
    .expect("another member's route");
    assert!(matches!(route, forwarding::ForwardRoute::Local));
    let mut wrong_headers = fixture.headers.clone();
    wrong_headers.insert(
        "cinemashare-viewer",
        "f".repeat(64).parse().expect("wrong viewer"),
    );
    let denied = client
        .post(format!("{operation}/end"))
        .headers(wrong_headers)
        .header("connection", "close")
        .body(known_body)
        .send()
        .await
        .expect("wrong cleanup principal");
    // The authenticated viewer has no matching retained route; routing
    // conceals another viewer's cleanup identity as not found.
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    stop.send(()).expect("stop");
    server.await.expect("server task").expect("shutdown");
    fixture.shutdown().await;
}

struct QueuedStartBytes {
    bytes: Vec<u8>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl AsRef<[u8]> for QueuedStartBytes {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
impl Drop for QueuedStartBytes {
    fn drop(&mut self) {
        self.dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
struct QueuedStartBody {
    data: Option<bytes::Bytes>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl hyper::body::Body for QueuedStartBody {
    type Data = bytes::Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Ready(
            self.data
                .take()
                .map(|data| Ok(hyper::body::Frame::data(data))),
        )
    }
    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }
}
impl Drop for QueuedStartBody {
    fn drop(&mut self) {
        self.dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
#[derive(Default)]
struct AcceptedWriterProbe {
    vtt: std::sync::atomic::AtomicBool,
    actor: std::sync::Mutex<Option<crate::transcode::source_actor::SourceViewerActor>>,
    settled_before_drop: std::sync::atomic::AtomicBool,
    gate: std::sync::atomic::AtomicBool,
    writer_waker: futures_util::task::AtomicWaker,
    blocked: std::sync::atomic::AtomicBool,
    queued_start: std::sync::atomic::AtomicBool,
    dropped: std::sync::atomic::AtomicBool,
}
struct GatedStartStream {
    stream: Option<tokio::net::TcpStream>,
    data_blocked: bool,
    probe: std::sync::Arc<AcceptedWriterProbe>,
}
impl Drop for GatedStartStream {
    fn drop(&mut self) {
        if self.data_blocked {
            if let Some(actor) = self
                .probe
                .actor
                .lock()
                .expect("actual Source actor probe")
                .as_ref()
            {
                self.probe.settled_before_drop.store(
                    actor.settlement_status() == Some(Ok(())),
                    std::sync::atomic::Ordering::SeqCst,
                );
            }
        }
        drop(self.stream.take());
        self.probe
            .dropped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
impl tokio::io::AsyncRead for GatedStartStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(self.stream.as_mut().expect("actual accepted IO")).poll_read(cx, buffer)
    }
}
impl tokio::io::AsyncWrite for GatedStartStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let marker: &[u8] = if self.probe.vtt.load(std::sync::atomic::Ordering::SeqCst) {
            b"Actual HTTP Source caption"
        } else {
            b"incarnation_id"
        };
        let source_data = bytes.windows(marker.len()).any(|part| part == marker);
        self.probe.writer_waker.register(cx.waker());
        if self.probe.gate.load(std::sync::atomic::Ordering::SeqCst)
            && (source_data || self.data_blocked)
        {
            self.data_blocked = true;
            if source_data {
                self.probe
                    .queued_start
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            // Publish the observed DATA before the waiter sees blocked.
            self.probe
                .blocked
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(self.stream.as_mut().expect("actual accepted IO")).poll_write(cx, bytes)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(self.stream.as_mut().expect("actual accepted IO")).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(self.stream.as_mut().expect("actual accepted IO")).poll_shutdown(cx)
    }
}
struct GatedStartListener {
    listener: tokio::net::TcpListener,
    probe: std::sync::Arc<AcceptedWriterProbe>,
}
impl crate::HttpAcceptor for GatedStartListener {
    type Stream = GatedStartStream;
    async fn accept(&self) -> std::io::Result<(Self::Stream, std::net::SocketAddr)> {
        let (stream, address) = self.listener.accept().await?;
        Ok((
            GatedStartStream {
                stream: Some(stream),
                data_blocked: false,
                probe: self.probe.clone(),
            },
            address,
        ))
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_queued_h1_h2_writer_closes_before_actual_settlement() {
    Box::pin(actual_queued_source_start()).await;
}
async fn actual_queued_source_start() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt;
    for h2 in [false, true] {
        let fixture = real_source_start_fixture().await;
        let probe = Arc::new(AcceptedWriterProbe::default());
        let body_dropped = Arc::new(AtomicBool::new(false));
        let bytes_dropped = Arc::new(AtomicBool::new(false));
        let (accepted, captured) = tokio::sync::oneshot::channel();
        let accepted = Arc::new(std::sync::Mutex::new(Some(accepted)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("private accepted listener");
        let address = listener.local_addr().expect("address");
        let app = super::super::sharing::peer_router((*fixture.state).clone()).layer(
            axum::middleware::from_fn({
                let probe = probe.clone();
                let body_dropped = body_dropped.clone();
                let bytes_dropped = bytes_dropped.clone();
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let probe = probe.clone();
                    let body_dropped = body_dropped.clone();
                    let bytes_dropped = bytes_dropped.clone();
                    let accepted = accepted.clone();
                    async move {
                        let connection = request
                            .extensions()
                            .get::<crate::SharingConnectionCancellation>()
                            .expect("actual accepted connection")
                            .clone();
                        accepted
                            .lock()
                            .expect("capture")
                            .take()
                            .expect("one request")
                            .send(connection)
                            .ok();
                        let response = next.run(request).await;
                        assert_eq!(response.status(), StatusCode::OK);
                        let (parts, body) = response.into_parts();
                        assert!(parts
                            .extensions
                            .get::<Arc<crate::transcode::source_actor::SourceResponseGuard>>()
                            .is_some());
                        let bytes = axum::body::to_bytes(body, 4 * 1024 * 1024)
                            .await
                            .expect("actual complete Source envelope");
                        assert!(serde_json::from_slice::<Value>(&bytes)
                            .expect("actual envelope")
                            .get("incarnation_id")
                            .is_some());
                        // Test-only controlled backpressure starts after actual
                        // production Start/guard admission. No DTO is fabricated.
                        probe.gate.store(true, Ordering::SeqCst);
                        axum::response::Response::from_parts(
                            parts,
                            axum::body::Body::new(QueuedStartBody {
                                data: Some(bytes::Bytes::from_owner(QueuedStartBytes {
                                    bytes: bytes.to_vec(),
                                    dropped: bytes_dropped,
                                })),
                                dropped: body_dropped,
                            }),
                        )
                    }
                }
            }),
        );
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(crate::serve_http(
            GatedStartListener {
                listener,
                probe: probe.clone(),
            },
            app,
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        let mut socket = tokio::net::TcpStream::connect(address)
            .await
            .expect("actual TCP client");
        let path = format!(
            "/sharing/v1/items/{}/files/{}/sessions",
            fixture.reference.item_id.as_str(),
            fixture.reference.file_id.as_str()
        );
        let mut h2_tasks = None;
        if h2 {
            let (mut sender, driver) =
                hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
                    .await
                    .expect("actual H2 handshake");
            let driver = tokio::spawn(driver);
            let mut request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("http://fixture{path}"))
                .body(axum::body::Body::from(fixture.request.clone()))
                .expect("actual H2 request");
            *request.headers_mut() = fixture.headers.clone();
            let send = tokio::spawn(async move { sender.send_request(request).await });
            h2_tasks = Some((driver, send));
        } else {
            let receiver = fixture.receiver_lines();
            let head = format!("POST {path} HTTP/1.1\r\nHost: fixture\r\nAuthorization: {}\r\nCinemaShare-Viewer: {}\r\n{receiver}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",fixture.headers.get("authorization").expect("auth").to_str().expect("text"),fixture.headers.get("cinemashare-viewer").expect("viewer").to_str().expect("text"),fixture.request.len());
            socket
                .write_all(head.as_bytes())
                .await
                .expect("actual H1 head");
            socket
                .write_all(&fixture.request)
                .await
                .expect("actual H1 request");
        }
        let connection = captured.await.expect("accepted connection");
        tokio::time::timeout(Duration::from_secs(30), async {
            while !probe.blocked.load(Ordering::SeqCst) || !body_dropped.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual Hyper drained body and blocked writer");
        // Small DATA can be copied into Hyper's own write buffer before
        // delivery. The gate passes headers and blocks only when the real
        // Source JSON is presented to the actual accepted writer.
        assert!(
            probe.queued_start.load(Ordering::SeqCst),
            "actual Source envelope remains in blocked H1/H2 writer buffer"
        );
        assert!(!probe.dropped.load(Ordering::SeqCst));
        assert!(!connection.closed().is_closed_for_test());
        let entry = fixture
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("actual registry")
            .first()
            .cloned()
            .expect("actual owner");
        let owned = entry
            .wait(Instant::now() + Duration::from_secs(1))
            .await
            .expect("actual published owner");
        let actor = owned.actor.clone();
        assert_eq!(actor.settlement_status(), None);
        let retire = tokio::spawn(async move { actor.retire_for_test().await });
        tokio::time::timeout(Duration::from_secs(8), connection.drain_token().cancelled())
            .await
            .expect("retirement requests graceful writer drain");
        assert!(!connection.closed().is_closed_for_test());
        assert_ne!(owned.actor.settlement_status(), Some(Ok(())));
        probe.gate.store(false, Ordering::SeqCst);
        probe.writer_waker.wake();
        tokio::time::timeout(Duration::from_secs(10), connection.closed().wait())
            .await
            .expect("actual accepted writer dropped");
        assert!(
            probe.dropped.load(Ordering::SeqCst),
            "accepted IO dropped before closure receipt"
        );
        assert!(
            bytes_dropped.load(Ordering::SeqCst),
            "queued actual DATA dropped before closure receipt"
        );
        tokio::time::timeout(Duration::from_secs(10), retire)
            .await
            .expect("physical/body/SQL settlement deadline")
            .expect("retire task")
            .expect("actual settled retirement");
        assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
        if let Some((driver, send)) = h2_tasks {
            driver.abort();
            send.abort();
        }
        stop.send(()).expect("stop");
        server.await.expect("server task").expect("server shutdown");
        fixture.shutdown().await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_start_disconnect_joins_actual_actor_and_fresh_exact_replay() {
    Box::pin(actual_source_http_start()).await;
}
async fn actual_source_http_start() {
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt;
    let fixture = real_source_start_fixture().await;
    let hold = fixture
        .state
        .transcode
        .test_hold_source_software_capacity()
        .expect("actual occupied software capacity");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("private fixture listener");
    let address = listener.local_addr().expect("private address");
    let router = super::super::sharing::peer_router((*fixture.state).clone());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let path = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("actual HTTP client");
    let mut initial = tokio::net::TcpStream::connect(address)
        .await
        .expect("actual initial TCP connection");
    let receiver = fixture.receiver_lines();
    let wire=format!("POST /sharing/v1/items/{}/files/{}/sessions HTTP/1.1\r\nHost: {address}\r\nAuthorization: {}\r\nCinemaShare-Viewer: {}\r\n{receiver}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",fixture.reference.item_id.as_str(),fixture.reference.file_id.as_str(),fixture.headers.get("authorization").expect("auth").to_str().expect("auth text"),fixture.headers.get("cinemashare-viewer").expect("viewer").to_str().expect("viewer text"),fixture.request.len());
    initial
        .write_all(wire.as_bytes())
        .await
        .expect("actual start headers");
    initial
        .write_all(&fixture.request)
        .await
        .expect("actual start body");
    initial.flush().await.expect("actual start sent");
    let deadline = Instant::now() + Duration::from_secs(10);
    let owned = loop {
        let entry = fixture
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("registry")
            .first()
            .cloned();
        if let Some(entry) = entry {
            let outcome = entry.result.lock().expect("actual owner outcome").clone();
            if let Some(result) = outcome {
                break result.expect("actual Source actor inserted");
            }
        }
        assert!(
            Instant::now() < deadline,
            "actual HTTP owner must be retained before cancelled waiter"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(fixture.state.transcode.test_software_threads_in_use(), 4);
    assert!(
        fixture
            .state
            .store
            .media_session_route_by_incarnation(
                &owned.assignment.binding().incarnation_id().to_string()
            )
            .await
            .expect("actual route read")
            .is_none(),
        "occupied admission has no published Source route"
    );
    drop(initial); // Actual TCP EOF drops only the HTTP waiter.
    assert_eq!(
        fixture
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("registry")
            .len(),
        1
    );
    drop(hold);
    let response = tokio::time::timeout(
        Duration::from_secs(20),
        client
            .post(&path)
            .headers(fixture.headers.clone())
            .body(fixture.request.clone())
            .send(),
    )
    .await
    .expect("actual retry deadline")
    .expect("actual HTTP retry");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .expect("private response"),
        "no-store"
    );
    let bytes = response.bytes().await.expect("guarded full Source body");
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("actual complete strict Source envelope");
    assert_eq!(
        decoded.incarnation_id(),
        owned.assignment.binding().incarnation_id()
    );
    let decoded_start = decoded.response();
    assert_eq!(
        decoded_start
            .control
            .as_ref()
            .expect("actual controller")
            .generation,
        decoded.incarnation_id().to_string()
    );
    let route = fixture
        .state
        .store
        .media_session_route_by_incarnation(&decoded.incarnation_id().to_string())
        .await
        .expect("actual route read")
        .expect("actual producer publication");
    assert_eq!(route.session_id, decoded_start.session_id);
    assert_eq!(route.publication_ready_at_ms, 0);
    let retry = client
        .post(&path)
        .headers(fixture.headers.clone())
        .body(fixture.request.clone())
        .send()
        .await
        .expect("exact metadata replay");
    assert_eq!(retry.status(), StatusCode::OK);
    assert_eq!(retry.bytes().await.expect("replay body"), bytes);
    let mut different: Value = serde_json::from_slice(&fixture.request).expect("canonical recipe");
    different["session"]["start"] = serde_json::json!(1);
    let conflict = client
        .post(&path)
        .headers(fixture.headers.clone())
        .body(serde_json::to_vec(&different).expect("changed recipe"))
        .send()
        .await
        .expect("conflict HTTP");
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    // A benign rotation authenticates the same stable grant and joins the
    // same actual Source owner; a rotating hash never keys its identity.
    let replacement = plurx_core::sharing::new_secret().expect("rotation credential");
    let new_hash =
        plurx_core::sharing::secret_hash(plurx_core::sharing::SecretDomain::Grant, &replacement);
    let (old_hash, _) = current_reference(&fixture.state, &fixture.headers, &fixture.reference)
        .await
        .expect("old current credential");
    assert_eq!(
        fixture
            .state
            .store
            .rotate_share(
                fixture.grant,
                Uuid::new_v4(),
                &old_hash,
                &new_hash,
                crate::state::clock_ms()
            )
            .await
            .expect("actual rotation"),
        plurx_core::sharing::MutationOutcome::Applied
    );
    let mut rotated = fixture.headers.clone();
    rotated.insert(
        "authorization",
        format!("CinemaShare {}", replacement.expose())
            .parse()
            .expect("new auth"),
    );
    let after_rotation = client
        .post(&path)
        .headers(rotated.clone())
        .body(fixture.request.clone())
        .send()
        .await
        .expect("rotated exact retry");
    assert_eq!(after_rotation.status(), StatusCode::OK);
    assert_eq!(after_rotation.bytes().await.expect("rotated body"), bytes);
    // An empty manager registry is not readiness or no-activation proof.
    // Keep the original real producer alive, but model lost in-process
    // HTTP/worker ownership with a new actual manager over the same Store.
    let mut untracked = (*fixture.state).clone();
    untracked.replace_transcode_for_test(std::sync::Arc::new(
        crate::transcode::TranscodeManager::new(
            std::sync::Arc::clone(&untracked.store),
            fixture._directory.path().join("untracked-workers"),
            plurx_core::transcode::EncoderCaps::default(),
            plurx_core::transcode::Pipeline::Cpu,
        ),
    ));
    let unknown = Box::pin(fixture_start(
        axum::extract::State(untracked.clone()),
        rotated.clone(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        axum::body::Body::from(fixture.request.clone()),
    ))
    .await
    .expect_err("stored response without actual owner must refuse");
    use axum::response::IntoResponse;
    assert_eq!(
        unknown.into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(untracked.transcode.test_software_threads_in_use(), 0);
    assert_eq!(owned.actor.settlement_status(), None);
    assert_eq!(
        untracked
            .source_http_starts
            .entries
            .lock()
            .expect("unresolved registry")
            .len(),
        1
    );
    // Hold the production handler's own response with its Body unread, not
    // an invented publication flag. `fixture_start` cannot supply it: it
    // reads the whole answer and drains its server, so no guard is left. The
    // connection that carried this one is already closed, so once retirement
    // has closed the replays' connection only this Body is still owed.
    let connection = crate::SharingConnectionCancellation::new();
    let held = Box::pin(start(
        axum::extract::State((*fixture.state).clone()),
        rotated.clone().into(),
        axum::extract::Path((
            fixture.reference.item_id.as_str().to_owned(),
            fixture.reference.file_id.as_str().to_owned(),
        )),
        Some(axum::Extension(connection.clone())),
        None,
        // The handler sees the recipe as its receiver step left it.
        axum::body::Body::from(fixture.received(&fixture.request)),
    ))
    .await
    .expect("actual guarded HTTP response");
    assert_eq!(held.status(), StatusCode::OK);
    connection.writer_closed();
    assert_eq!(
        owned.actor.source_body_count_for_test(),
        1,
        "the actor counts the unread Start Body"
    );
    let retiring = owned.actor.clone();
    let retirement = tokio::spawn(async move { retiring.retire_for_test().await });
    // Settlement ends the durable route, then waits for its responses. Wait
    // for that point, so the hold is judged where the Body is the barrier
    // and not while retirement still has other work to do.
    let incarnation = decoded.incarnation_id().to_string();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let ended = fixture
                .state
                .store
                .media_session_route_by_incarnation(&incarnation)
                .await
                .expect("actual route read")
                .is_some_and(|route| route.state == "ended");
            if ended && owned.actor.source_writer_count_for_test() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("retirement reached its response barrier");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !retirement.is_finished(),
        "actual returned Start Body keeps retirement barrier"
    );
    assert_eq!(owned.actor.settlement_status(), None);
    fixture
        .state
        .store
        .revoke_share(fixture.grant, crate::state::clock_ms())
        .await
        .expect("actual revoke");
    let revoked = client
        .post(&path)
        .headers(rotated)
        .body(fixture.request.clone())
        .send()
        .await
        .expect("revoked retry");
    assert!(!revoked.status().is_success());
    assert_eq!(owned.actor.source_body_count_for_test(), 1);
    assert_eq!(
        fixture.held_source_bindings().await,
        1,
        "the durable release waits for the held Start Body"
    );
    assert!(
        !retirement.is_finished(),
        "revocation cannot settle past the held Start Body"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(15), retirement)
        .await
        .expect("physical settlement deadline")
        .expect("detached retirement task")
        .expect("actual physical/body/SQL settlement");
    assert_eq!(fixture.held_source_bindings().await, 0);
    assert_eq!(owned.actor.settlement_status(), Some(Ok(())));
    assert_eq!(fixture.state.transcode.test_software_threads_in_use(), 0);
    let _ = stop.send(());
    server
        .await
        .expect("server join")
        .expect("actual server shutdown");
    drop((owned, client));
    fixture.shutdown().await;
}
fn fixture() -> Value {
    json!({"reference":{"server_id":Uuid::new_v4(),"catalogue_epoch":Uuid::new_v4(),"library_id":"0","item_id":"9007199254740993","file_id":"9223372036854775807","revision":"a".repeat(64)},"session":{"playback_id":"actual-client-instance","request_id":Uuid::new_v4(),"copy":true,"presentation":"vod","start":0,"caps":{"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]}}})
}
fn parse(value: &Value) -> Result<SourceStartInput, ApiError> {
    parse_start_request(
        &serde_json::to_vec(value).expect("canonical JSON"),
        "9007199254740993",
        "9223372036854775807",
    )
}
#[test]
fn sharing_source_start_request_preserves_complete_actual_create_session_and_exact_source_ids() {
    let value = fixture();
    let input = parse(&value).expect("actual Source start body");
    assert_eq!(input.reference.library_id.as_str(), "0");
    assert_eq!(input.reference.item_id.as_str(), "9007199254740993");
    assert_eq!(input.reference.file_id.as_str(), "9223372036854775807");
    assert_eq!(
        input.session.request_id.as_deref(),
        Some(input.request_id.to_string().as_str())
    );
    assert_eq!(
        input.canonical_recipe,
        serde_json::to_vec(&value).expect("recipe")
    );
}
#[test]
fn sharing_source_start_request_refuses_unknown_nested_fields_duplicates_and_path_drift() {
    let value = fixture();
    for path in ["", "/session", "/session/caps", "/session/caps/video/0"] {
        let mut bad = value.clone();
        let field = if path.is_empty() {
            &mut bad
        } else {
            bad.pointer_mut(path).expect("path")
        };
        field["foreign_authority"] = json!(true);
        assert!(parse(&bad).is_err(), "unknown {path}");
    }
    assert!(parse_start_request(
        &serde_json::to_vec(&value).expect("JSON"),
        "1",
        "9223372036854775807"
    )
    .is_err());
    let duplicate = format!(
        "{{\"reference\":{},\"session\":{},\"session\":{}}}",
        value["reference"], value["session"], value["session"]
    );
    assert!(parse_start_request(
        duplicate.as_bytes(),
        "9007199254740993",
        "9223372036854775807"
    )
    .is_err());
    let mut bad = value;
    bad["session"]["request_id"] = json!(Uuid::nil());
    assert!(parse(&bad).is_err());
}
#[test]
fn sharing_source_start_viewer_requires_single_sensitive_hash_shape() {
    let mut headers = HeaderMap::new();
    headers.insert("cinemashare-viewer", "a".repeat(64).parse().expect("hash"));
    assert_eq!(viewer_hash(&headers).expect("viewer"), "a".repeat(64));
    headers.append(
        "cinemashare-viewer",
        "b".repeat(64).parse().expect("duplicate"),
    );
    assert!(viewer_hash(&headers).is_err());
    for invalid in ["A".repeat(64), "g".repeat(64), "a".repeat(63)] {
        headers.remove("cinemashare-viewer");
        headers.insert("cinemashare-viewer", invalid.parse().expect("header"));
        assert!(viewer_hash(&headers).is_err());
    }
}
#[test]
fn sharing_source_start_registry_binds_full_identity_and_keeps_owner_after_waiter_drop() {
    let value = fixture();
    let input = parse(&value).expect("request");
    let grant = Uuid::new_v4();
    let viewer = "a".repeat(64);
    let registry = SourceStartRegistry::default();
    let (first, new) = registry
        .register(grant, &viewer, &input, &"d".repeat(64))
        .expect("first");
    assert!(new);
    let pointer = std::sync::Arc::as_ptr(&first);
    drop(first);
    let (retry, new) = registry
        .register(grant, &viewer, &input, &"d".repeat(64))
        .expect("retry");
    assert!(!new);
    assert_eq!(std::sync::Arc::as_ptr(&retry), pointer);
    let mut changed = value.clone();
    changed["session"]["quality_auto"] = json!(true);
    assert!(matches!(
        registry.register(
            grant,
            &viewer,
            &parse(&changed).expect("changed body"),
            &"d".repeat(64)
        ),
        Err(SourceStartFailure::Conflict)
    ));
    let mut changed = value;
    changed["reference"]["revision"] = json!("b".repeat(64));
    assert!(matches!(
        registry.register(
            grant,
            &viewer,
            &parse(&changed).expect("changed reference"),
            &"d".repeat(64)
        ),
        Err(SourceStartFailure::Conflict)
    ));
    assert!(
        registry
            .register(Uuid::new_v4(), &viewer, &input, &"d".repeat(64))
            .expect("other grant")
            .1
    );
    assert!(
        registry
            .register(grant, &"b".repeat(64), &input, &"d".repeat(64))
            .expect("other viewer")
            .1
    );
    let second = SourceStartRegistry::default();
    let (other, new) = second
        .register(grant, &viewer, &input, &"d".repeat(64))
        .expect("independent registry");
    assert!(new);
    assert!(!std::sync::Arc::ptr_eq(&retry, &other));
}
#[test]
fn sharing_source_start_registry_refuses_ninth_retained_owner_without_evicting_unknown_requests() {
    let registry = SourceStartRegistry::default();
    let grant = Uuid::new_v4();
    let viewer = "a".repeat(64);
    let mut value = fixture();
    for n in 0..8 {
        let viewer = format!("{n:064x}");
        value["session"]["request_id"] = json!(Uuid::new_v4());
        let input = parse(&value).expect("request");
        assert!(
            registry
                .register(grant, &viewer, &input, &"d".repeat(64))
                .expect("bounded entry")
                .1
        );
    }
    value["session"]["request_id"] = json!(Uuid::new_v4());
    assert!(matches!(
        registry.register(
            grant,
            &viewer,
            &parse(&value).expect("ninth"),
            &"d".repeat(64)
        ),
        Err(SourceStartFailure::Capacity)
    ));
    assert_eq!(registry.entries.lock().expect("entries").len(), 8);
    // A replacement for an existing viewer gets its own physical entry,
    // even with all eight viewer slots held.
    assert!(
        registry
            .register(
                grant,
                &format!("{:064x}", 1),
                &parse(&value).expect("successor"),
                &"d".repeat(64)
            )
            .expect("same viewer")
            .1
    );
    value["session"]["request_id"] = json!(Uuid::new_v4());
    let third = parse(&value).expect("third");
    assert!(matches!(
        registry.register(grant, &format!("{:064x}", 1), &third, &"d".repeat(64)),
        Err(SourceStartFailure::Capacity)
    ));
    let mut other = parse(&value).expect("another film");
    other.reference.file_id = plurx_core::sharing::SourceId::parse("9944").unwrap();
    assert!(matches!(
        registry.register(grant, &format!("{:064x}", 2), &other, &"d".repeat(64)),
        Err(SourceStartFailure::Capacity)
    ));
    assert_eq!(registry.entries.lock().expect("entries").len(), 9);
}
#[test]
fn sharing_source_start_registry_moves_a_joined_failed_start_to_the_settled_cache() {
    let registry = SourceStartRegistry::default();
    let grant = Uuid::new_v4();
    let viewer = "a".repeat(64);
    let mut value = fixture();
    let mut retained = Vec::new();
    for i in 0..8 {
        let viewer = if i == 0 {
            viewer.clone()
        } else {
            format!("{i:064x}")
        };
        value["session"]["request_id"] = json!(Uuid::new_v4());
        let input = parse(&value).expect("request");
        let (entry, new) = registry
            .register(grant, &viewer, &input, &"d".repeat(64))
            .expect("bounded entry");
        assert!(new);
        retained.push((input, entry));
    }
    let (failed_input, failed) = retained.remove(0);
    // The supervisor publishes an outcome only after its worker joined.
    // A failure there handed no actor to this entry, so nothing in this
    // process still works for it.
    *failed.task.joined.lock().expect("joined failed supervisor") =
        Some(SourceStartTaskJoined::Returned);
    *failed.result.lock().expect("Source HTTP outcome") =
        Some(Err(SourceStartFailure::Unavailable));
    value["session"]["request_id"] = json!(Uuid::new_v4());
    assert!(
        registry
            .register(
                grant,
                &viewer,
                &parse(&value).expect("ninth"),
                &"d".repeat(64)
            )
            .expect("the failed start's slot is free")
            .1
    );
    assert_eq!(registry.entries.lock().expect("entries").len(), 8);
    assert_eq!(registry.settled.lock().expect("cache").len(), 1);
    let (replay, new) = registry
        .register(grant, &viewer, &failed_input, &"d".repeat(64))
        .expect("the failed receipt still answers its request");
    assert!(!new);
    assert!(std::sync::Arc::ptr_eq(&replay, &failed));
}

/// S6/S7/S10 at the Source. A Start that carries the viewer's clock is
/// answered on it: a typed `startup_timeout` with `Retry-After` while the
/// entry is still working, and a rejoin of that same entry and incarnation by
/// the same request. The clock bounds answers only: owned preparation keeps
/// its own budget, and a viewer who leaves (an End mid-preparation)
/// settles that preparation, and the entry finishes after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_budgeted_start_answers_not_yet_and_rejoins_the_same_entry() {
    Box::pin(actual_source_budgeted_start()).await;
}
async fn actual_source_budgeted_start() {
    use std::time::{Duration, Instant};
    let fixture = real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None).await;
    // Occupied software capacity: the Source cannot publish until released.
    let hold = fixture
        .state
        .transcode
        .test_hold_source_software_capacity()
        .expect("actual occupied software capacity");
    // Hold pure preparation through the viewer-clock checks. Only after the
    // NotYet rejoin do we let this real worker enter its unchanged queue.
    let preparation = fixture
        .state
        .source_http_starts
        .preparation_finished_pause
        .arm("budgeted_start_preparation");
    let copy_pause = fixture
        .state
        .transcode
        .pause_source_copy_after_admission(crate::seam_hooks::ASYNC_PAUSE_BOUND);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("private fixture listener");
    let address = listener.local_addr().expect("private address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let path = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("actual HTTP client");
    // Two independent requests of the same file: one whose viewer leaves
    // mid-preparation, and one that will publish.
    let request_template = fixture.request.clone();
    let body = |request_id: Uuid| {
        let mut value: Value = serde_json::from_slice(&request_template).expect("recipe");
        value["session"]["request_id"] = json!(request_id.to_string());
        serde_json::to_vec(&value).expect("recipe bytes")
    };
    let (rejoined, abandoned) = (Uuid::new_v4(), Uuid::new_v4());
    let request_headers = fixture.headers.clone();
    let post = |bytes: Vec<u8>, remaining: Option<u64>| {
        let mut request = client
            .post(&path)
            .headers(request_headers.clone())
            .body(bytes);
        if let Some(ms) = remaining {
            request = request.header(super::super::hls::STARTUP_REMAINING_HEADER, ms.to_string());
        }
        async move {
            let response = request.send().await.expect("actual Source answer");
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response.bytes().await.expect("actual Source body");
            (status, headers, bytes)
        }
    };
    let typed = |bytes: &[u8]| -> String {
        serde_json::from_slice::<Value>(bytes)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    let state = std::sync::Arc::clone(&fixture.state);
    let entry_of = |request_id: Uuid| {
        state
            .source_http_starts
            .entries
            .lock()
            .expect("registry")
            .iter()
            .find(|entry| entry.identity.request_id == request_id)
            .cloned()
    };
    let file = fixture
        .state
        .store
        .playback_planning_snapshot(1, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("Source planning read")
        .expect("Source file")
        .file;
    let indexed = || {
        let store = std::sync::Arc::clone(&state.store);
        let (id, size, mtime) = (file.id, file.size, file.mtime);
        async move {
            store
                .holds_fragment_index_for_source(id, size, mtime)
                .await
                .expect("node-local index read")
        }
    };
    assert!(!indexed().await, "the fixture title starts cold");
    // Route discovery itself is an answer wait, before any Start exists.
    // Keep its actual seam parked past the caller's allowance: a typed
    // answer must not wait for discovery or create a Source entry.
    let pause = fixture
        .state
        .source_http_starts
        .discovery_pause
        .arm("source_route_discovery");
    let request = client
        .post(&path)
        .headers(fixture.headers.clone())
        .header(super::super::hls::STARTUP_REMAINING_HEADER, "300")
        .body(body(Uuid::new_v4()));
    let discovery = tokio::spawn(async move {
        let response = request.send().await.expect("discovery answer");
        let status = response.status();
        let bytes = response.bytes().await.expect("discovery body");
        (status, bytes)
    });
    let held = pause.reached().await;
    let (status, bytes) = tokio::time::timeout(Duration::from_secs(1), discovery)
        .await
        .expect("the caller clock bounds parked discovery")
        .expect("discovery caller joined");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(typed(&bytes), "startup_timeout");
    assert_eq!(fixture.state.source_http_starts.live_entries(), 0);
    held.release();

    // Discovery that finishes locally consumes the same answer allowance.
    // Hold it for 1.5 s of a 2 s clock, then keep actual preparation queued:
    // restarting the header clock in the local handler would answer at 3.5 s.
    let pause = fixture
        .state
        .source_http_starts
        .discovery_pause
        .arm("source_local_discovery");
    let request = client
        .post(&path)
        .headers(fixture.headers.clone())
        .header(super::super::hls::STARTUP_REMAINING_HEADER, "2000")
        .body(body(abandoned));
    let began = Instant::now();
    let caller = tokio::spawn(async move {
        let response = request.send().await.expect("local Source answer");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.bytes().await.expect("local Source body");
        (status, headers, bytes)
    });
    let held = pause.reached().await;
    tokio::time::sleep_until(tokio::time::Instant::from_std(
        began + Duration::from_millis(1500),
    ))
    .await;
    held.release();
    let (status, headers, bytes) = caller.await.expect("local caller joined");
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(typed(&bytes[..]), "startup_timeout");
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert!(
        began.elapsed() < Duration::from_millis(2600),
        "local fall-through preserves the ingress clock"
    );
    // Past the viewer's whole window (2 s plus the re-post grace) the
    // same entry is still retained in pure preparation on its own budget.
    tokio::time::sleep_until(tokio::time::Instant::from_std(
        began + Duration::from_millis(4_600),
    ))
    .await;
    let held_preparation = preparation.reached().await;
    let entry = entry_of(abandoned).expect("the original start is still retained");
    let planned_incarnation = entry
        .task
        .stage
        .lock()
        .expect("stage")
        .incarnation()
        .expect("the original start has a planned incarnation");
    // The first answer expired before assignment, so its driver could not
    // register ingress custody. Repost without an answer clock so the real
    // driver can register once preparation releases and the factory can run.
    let mut admission = tokio::spawn(post(body(abandoned), None));
    let viewer_elapsed_before_release = began.elapsed();
    let preparation_released_at = Instant::now();
    held_preparation.release();
    // Free capacity before the actual queue's five-second limit. The next
    // observation is the real admitted copy, with permit/fence/authority.
    drop(hold);
    let held_copy = tokio::select! {
        held = copy_pause.reached() => held,
        answer = &mut admission => {
            let (status, _, bytes) = answer.expect("admission caller joined");
            panic!(
                "the admission repost answered before the copy was admitted: {status} {}",
                String::from_utf8_lossy(&bytes),
            );
        }
    };
    let copy_after_preparation_release = preparation_released_at.elapsed();
    // Rejoin while the actual admitted copy is held, rather than inferring
    // a live preparation from a planned incarnation.
    let (status, _, bytes) = post(body(abandoned), Some(300)).await;
    assert_eq!(
        (status, typed(&bytes[..])),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "startup_timeout".to_owned()
        ),
        "the viewer's window does not end owned preparation: {}; viewer_elapsed={viewer_elapsed_before_release:?}, copy_after_preparation_release={copy_after_preparation_release:?}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(std::sync::Arc::ptr_eq(
        &entry,
        &entry_of(abandoned).expect("the abandoned start's entry")
    ));
    let incarnation = ingress::actual_assignment(&entry)
        .expect("the entry owns its assignment")
        .binding()
        .incarnation_id();
    assert_eq!(incarnation, planned_incarnation);
    // Deliver End while this exact admitted copy is held.
    // Its stage cannot complete or its queue expire before End ownership.
    // Releasing the seam lets the real preparation settle.
    let end_url = format!("{path}/{abandoned}/end");
    // End must arrive on a fresh driver: the Start driver's retained
    // ingress custody cannot be settled while that same driver awaits End.
    let end_client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("independent End client");
    let end = tokio::spawn({
        let request = end_client
            .post(end_url)
            .headers(fixture.headers.clone())
            .header("connection", "close")
            .body(body(abandoned));
        async move {
            let response = request.send().await.expect("End");
            let status = response.status();
            let bytes = response.bytes().await.expect("End receipt");
            assert_eq!(
                status,
                StatusCode::OK,
                "actual End settlement: {}",
                String::from_utf8_lossy(&bytes)
            );
            bytes
        }
    });
    let (status, _, bytes) = tokio::time::timeout(Duration::from_secs(5), admission)
        .await
        .expect("End retires the admitted Start waiter")
        .expect("admission caller joined");
    assert!(entry.ending.lock().expect("End").is_some());
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(typed(&bytes), "sharing_start_unavailable");
    assert!(
        held_copy.is_held(),
        "owned copy hold expired before End observation"
    );
    held_copy.release();
    let receipt = tokio::time::timeout(Duration::from_secs(40), end)
        .await
        .expect("the abandoned start settles after its preparation")
        .expect("End task");
    let receipt: Value = serde_json::from_slice(&receipt).expect("closed receipt");
    assert_eq!(receipt["incarnation_id"], json!(incarnation));
    assert_eq!(receipt["settled"], true);
    assert!(receipt.get("session_id").is_none(), "never published");
    assert!(
        !indexed().await,
        "a shared start never reads the whole film"
    );
    let hold = fixture
        .state
        .transcode
        .test_hold_source_software_capacity()
        .expect("software capacity occupied again");
    // The Start that publishes: told "not yet" on its 4 s clock while
    // capacity is held (inside the 5 s admission queue), its entry and
    // incarnation retained.
    let began = Instant::now();
    let (status, headers, bytes) = post(body(rejoined), Some(4_000)).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(typed(&bytes[..]), "startup_timeout");
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert!(
        began.elapsed() < Duration::from_millis(4_900),
        "answered on the viewer's clock"
    );
    let entry = entry_of(rejoined).expect("the not-yet keeps its entry");
    let incarnation = entry
        .task
        .stage
        .lock()
        .expect("stage")
        .incarnation()
        .expect("the entry owns its claim");
    assert!(
        entry
            .result
            .lock()
            .expect("outcome")
            .as_ref()
            .is_none_or(Result::is_ok),
        "a not-yet never settles the entry"
    );
    drop(hold);
    // The client's ladder: re-post the same request until it is published.
    // Besides "not yet", the ladder re-posts the Source's other typed
    // "unavailable for now" answer: a replicated authority read that missed
    // its store bound (as on a loaded runner) answers
    // `sharing_authority_unavailable` with `Retry-After`, which a receiver
    // retries and never reads as a refusal. The re-post must still rejoin the
    // same entry and incarnation, asserted below. The bound is liveness.
    let bytes = loop {
        let (status, headers, bytes) = post(body(rejoined), Some(1_000)).await;
        if status == StatusCode::OK {
            break bytes;
        }
        let code = typed(&bytes[..]);
        let transient_authority = status == StatusCode::SERVICE_UNAVAILABLE
            && code == "sharing_authority_unavailable"
            && headers.contains_key("retry-after");
        assert!(
            code == "startup_timeout" || transient_authority,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "published on the Source's own preparation budget"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let decoded = super::super::decode_source_start_response(&bytes, &fixture.reference)
        .expect("complete strict Source envelope");
    assert_eq!(
        decoded.incarnation_id(),
        incarnation,
        "the retry joined the same Source incarnation"
    );
    assert!(std::sync::Arc::ptr_eq(
        &entry,
        &entry_of(rejoined).expect("still registered")
    ));
    let _ = stop.send(());
    server
        .await
        .expect("server joined")
        .expect("server drained");
    fixture.shutdown().await;
}

/// S11 at the Source: a Start without the viewer's clock (an older receiver,
/// or a client that sent none) is held exactly as today. No answer comes at
/// the clock's 10 s cap, and whatever it is finally told is not one of the
/// typed retries it never asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_http_unclocked_start_keeps_todays_shapes() {
    Box::pin(actual_source_unclocked_start()).await;
}
async fn actual_source_unclocked_start() {
    use std::time::Duration;
    let fixture = real_source_start_fixture().await;
    let hold = fixture
        .state
        .transcode
        .test_hold_source_software_capacity()
        .expect("actual occupied software capacity");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("private fixture listener");
    let address = listener.local_addr().expect("private address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::super::sharing::peer_router((*fixture.state).clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let path = format!(
        "http://{address}/sharing/v1/items/{}/files/{}/sessions",
        fixture.reference.item_id.as_str(),
        fixture.reference.file_id.as_str()
    );
    let request = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("actual HTTP client")
        .post(&path)
        .headers(fixture.headers.clone())
        .body(fixture.request.clone());
    let answer = tokio::spawn(async move {
        let response = request.send().await.expect("actual Source answer");
        let headers = response.headers().clone();
        (headers, response.bytes().await.expect("actual Source body"))
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !answer.is_finished(),
        "an unclocked Start is held, never answered a quick not-yet"
    );
    let (headers, bytes) = tokio::time::timeout(Duration::from_secs(60), answer)
        .await
        .expect("the unclocked Start ends on today's bounds")
        .expect("waiter");
    let code = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| value["code"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(headers.get("retry-after").is_none(), "{code}");
    assert!(
        !["startup_timeout", "media_session_overloaded"].contains(&code.as_str()),
        "{code}"
    );
    drop(hold);
    let _ = stop.send(());
    server
        .await
        .expect("server joined")
        .expect("server drained");
    fixture.shutdown().await;
}

/// The receiver relays exactly the codes in `SOURCE_START_REFUSAL_CODES`: the
/// list is every typed 422 a Source Start answers and nothing else. The match
/// is exhaustive, so a new failure must be placed; a stale entry fails the
/// set equality.
#[test]
fn every_typed_source_start_refusal_is_relayable() {
    use SourceStartFailure as F;
    fn every() -> [F; 19] {
        // Compile-time completeness: adding a variant breaks this match.
        let _ = |failure: F| match failure {
            F::Unavailable
            | F::NotYet
            | F::RescanRequired
            | F::CopyTargetExceeded
            | F::CopyInitContractChanged
            | F::CopyClockUnknown
            | F::CopySyncUnverified
            | F::CopyInputLimit
            | F::CopyOutputSkew
            | F::CopyHevcInspectionFailed
            | F::HevcConfigurationUnsupported
            | F::SourceDeclarationUnsupported(_)
            | F::CopyRecipeDisagrees(_)
            | F::Capacity
            | F::Conflict
            | F::Unresolved
            | F::Unsupported
            | F::Deadline
            | F::RetargetUnassigned => (),
        };
        [
            F::Unavailable,
            F::NotYet,
            F::RescanRequired,
            F::CopyTargetExceeded,
            F::CopyInitContractChanged,
            F::CopyClockUnknown,
            F::CopySyncUnverified,
            F::CopyInputLimit,
            F::CopyOutputSkew,
            F::CopyHevcInspectionFailed,
            F::HevcConfigurationUnsupported,
            F::SourceDeclarationUnsupported("bit_depth"),
            F::CopyRecipeDisagrees("transfer"),
            F::Capacity,
            F::Conflict,
            F::Unresolved,
            F::Unsupported,
            F::Deadline,
            F::RetargetUnassigned,
        ]
    }
    let answered: std::collections::BTreeSet<&str> = every()
        .into_iter()
        .filter_map(|failure| match failure.response() {
            ApiError::Typed {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code,
                ..
            } => Some(code),
            _ => None,
        })
        .collect();
    let listed: std::collections::BTreeSet<&str> =
        super::SOURCE_START_REFUSAL_CODES.iter().copied().collect();
    assert_eq!(answered, listed);
    assert_eq!(listed.len(), super::SOURCE_START_REFUSAL_CODES.len());
    // Every other answer is a code the receiver keeps as its reason, so none
    // of this build's own refusals reaches it as "unrecognized".
    for failure in every() {
        let (ApiError::Typed { status, code, .. } | ApiError::TypedRetry { status, code, .. }) =
            failure.response()
        else {
            panic!("an untyped Source refusal {failure:?}");
        };
        if status != StatusCode::UNPROCESSABLE_ENTITY {
            assert!(
                crate::sharing::start_decode::SOURCE_START_FAILURE_CODES.contains(&code),
                "{code} is not in SOURCE_START_FAILURE_CODES"
            );
        }
    }
}

/// A declaration the copy cannot carry answers its own typed 422, never the
/// 409 `source_rescan_required`, and the reply names the condition.
#[test]
fn a_source_declaration_refusal_answers_its_own_code_and_condition() {
    let producer = crate::transcode::source_actor::SourceWorkerError::SourceDeclarationUnsupported(
        "bit_depth",
    );
    let ApiError::Typed {
        status,
        code,
        message,
    } = SourceStartFailure::from(producer).response()
    else {
        panic!("a typed refusal");
    };
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, "source_declaration_unsupported");
    assert!(message.contains("bit_depth"), "{message}");
    assert!(super::SOURCE_START_REFUSAL_CODES.contains(&code));
}

/// A head that disagrees with the delivery's own copy recipe answers its own
/// typed 422, not the file-declaration code, and names the condition.
#[test]
fn a_copy_recipe_disagreement_answers_its_own_code_and_condition() {
    let producer =
        crate::transcode::source_actor::SourceWorkerError::CopyRecipeDisagrees("transfer");
    let ApiError::Typed {
        status,
        code,
        message,
    } = SourceStartFailure::from(producer).response()
    else {
        panic!("a typed refusal");
    };
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, "copy_recipe_disagrees");
    assert!(message.contains("transfer"), "{message}");
    assert!(super::SOURCE_START_REFUSAL_CODES.contains(&code));
}

#[test]
fn source_start_refusals_expose_stage_and_response_code() {
    let counts = super::SourceStartRefusals::default();
    let producer = crate::transcode::source_actor::SourceWorkerError::CopyHevcInspectionFailed;
    let mut inspection = SourceStartFailure::from(producer)
        .response()
        .into_response();
    assert_eq!(inspection.status(), StatusCode::SERVICE_UNAVAILABLE);
    inspection
        .extensions_mut()
        .insert(super::SourceStartStage("wait_ready"));
    for _ in 0..2 {
        counts.record(&inspection);
    }
    inspection
        .extensions_mut()
        .insert(super::SourceStartStage("prepare"));
    counts.record(&inspection);
    counts.record(&ApiError::Unauthorized.into_response());
    counts.record(&StatusCode::OK.into_response());
    let exposition = counts.prometheus();
    assert_eq!(
        exposition.lines().skip(1).collect::<Vec<_>>(),
        [
            "# TYPE plurx_shared_source_start_refusals_total counter",
            "plurx_shared_source_start_refusals_total{stage=\"peer_guard\",code=\"401\"} 1",
            "plurx_shared_source_start_refusals_total{stage=\"prepare\",code=\"copy_hevc_inspection_failed\"} 1",
            "plurx_shared_source_start_refusals_total{stage=\"wait_ready\",code=\"copy_hevc_inspection_failed\"} 2",
        ]
    );
}

#[tokio::test]
async fn source_start_observer_counts_the_final_post_response_once() {
    use tower::ServiceExt as _;
    async fn answer() -> axum::response::Response {
        let mut response = ApiError::typed(
            StatusCode::TOO_MANY_REQUESTS,
            "sharing_body_capacity",
            "sharing body capacity",
        )
        .into_response();
        response
            .extensions_mut()
            .insert(super::SourceStartStage("test_start_observer"));
        response
    }
    let app = axum::Router::new()
        .route(
            super::forwarding::INGRESS_ROUTE,
            axum::routing::post(answer).get(answer),
        )
        .route_layer(axum::middleware::from_fn(super::observe_source_start));
    for method in ["GET", "POST"] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri("/sharing/v1/items/item/files/file/sessions")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(super::source_start_refusals_prometheus().lines().any(|line|
        line == "plurx_shared_source_start_refusals_total{stage=\"test_start_observer\",code=\"sharing_body_capacity\"} 1"));
}

/// Avatar 6751 (2026-11-23): the viewer was told `copy_sync_unverified` for a
/// copy whose fragments outgrew the copy's input hold. The receiver relays a
/// Source Start refusal's code as it is, so the code must be the cause.
#[test]
fn a_copy_input_limit_reaches_the_receiver_as_its_own_code() {
    let answer =
        SourceStartFailure::from(crate::transcode::source_actor::SourceWorkerError::CopyInputLimit)
            .response();
    assert!(
        matches!(
            answer,
            ApiError::Typed {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "copy_range_input_limit",
                ..
            }
        ),
        "{answer:?}"
    );
}

/// AC-7: every stage a Source owner or the Start task can fail at is in the
/// closed set a refusal may name, so a new stage cannot reach the wire
/// unlisted, and the receiver's decoder (which drops unlisted stages) agrees.
#[test]
fn every_start_stage_an_owner_assigns_is_in_the_closed_stage_set() {
    let sources = [
        include_str!("../../../../plurxd-media-core/src/transcode/source_actor.rs"),
        include_str!("../../../../plurxd-media-core/src/transcode/source_actor/growing.rs"),
    ];
    let mut assigned = Vec::new();
    for source in sources {
        for marker in ["startup_stage = \"", "*stage = \""] {
            for (at, _) in source.match_indices(marker) {
                let rest = &source[at + marker.len()..];
                assigned.push(&rest[..rest.find('"').expect("closed literal")]);
            }
        }
    }
    assert!(
        assigned.len() > 40,
        "found {} stage literals",
        assigned.len()
    );
    let this = include_str!("../shared_source_playback.rs");
    let names = &this[this
        .find("    fn name(&self) -> &'static str {")
        .expect("name()")..];
    let names = &names[..names.find("\n    }\n").expect("end of name()")];
    for (at, _) in names.match_indices("=> \"") {
        let rest = &names[at + 4..];
        assigned.push(&rest[..rest.find('"').expect("closed literal")]);
    }
    for stage in assigned {
        assert!(
            super::SOURCE_START_STAGES.contains(&stage),
            "stage {stage:?} is assigned but missing from SOURCE_START_STAGES"
        );
    }
}

/// A refusal names its stage only when asked to, only as a typed refusal's
/// extra field, and only for a stage of the closed set.
#[test]
fn a_refusal_names_its_stage_only_for_an_affirmed_listed_stage() {
    let staged = SourceStartFailure::SourceDeclarationUnsupported("bit_depth")
        .response_at(Some("growing.copy_head_caps"));
    let ApiError::TypedDetail {
        status,
        code,
        detail,
        ..
    } = staged
    else {
        panic!("a staged typed refusal");
    };
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, "source_declaration_unsupported");
    assert_eq!(
        detail.get("stage"),
        Some(&Value::from("growing.copy_head_caps"))
    );
    assert!(matches!(
        SourceStartFailure::Unresolved.response_at(None),
        ApiError::Typed { .. }
    ));
    assert!(matches!(
        SourceStartFailure::Unresolved.response_at(Some("not_a_stage")),
        ApiError::Typed { .. }
    ));

    use super::receiver_presentation::{
        authenticated_receiver_start_refusal_stage as affirmed, START_REFUSAL_RECEIVER_HEADER,
        START_REFUSAL_RECEIVER_HEADER_VALUE,
    };
    let mut headers = axum::http::HeaderMap::new();
    assert!(!affirmed(&headers));
    headers.insert(
        START_REFUSAL_RECEIVER_HEADER,
        START_REFUSAL_RECEIVER_HEADER_VALUE.parse().expect("header"),
    );
    assert!(affirmed(&headers));
    headers.append(
        START_REFUSAL_RECEIVER_HEADER,
        START_REFUSAL_RECEIVER_HEADER_VALUE.parse().expect("header"),
    );
    assert!(!affirmed(&headers), "a duplicated affirmation is absent");
    let mut wrong = axum::http::HeaderMap::new();
    wrong.insert(
        START_REFUSAL_RECEIVER_HEADER,
        "stage-v2".parse().expect("header"),
    );
    assert!(!affirmed(&wrong));
}

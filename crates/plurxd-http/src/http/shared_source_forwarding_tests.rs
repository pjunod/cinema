//! Real member authentication and accepted-driver forwarding. Both nodes share
//! the test filesystem; this qualifies a non-serving ingress, not remote mounts.
use super::*;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct FixtureServer {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<anyhow::Result<crate::HttpDrain>>,
}
impl FixtureServer {
    fn spawn(observation: Arc<crate::StartupObservationHttp>, router: axum::Router) -> Self {
        // Before the spawn: a client may connect before the task is polled.
        observation
            .activate(router)
            .expect("fixture router activation");
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            observation
                .serve_activated(async move {
                    let _ = stopped.await;
                })
                .await
        });
        Self {
            stop: Some(stop),
            task,
        }
    }
    fn restart(listener: tokio::net::TcpListener, router: axum::Router) -> Self {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(crate::serve_http(
            listener,
            router,
            async move {
                let _ = stopped.await;
            },
            crate::HTTP_TIMEOUTS,
        ));
        Self {
            stop: Some(stop),
            task,
        }
    }
    async fn finish(mut self) {
        let _ = self.stop.take().expect("owned accept stop").send(());
        let drained = tokio::time::timeout(Duration::from_secs(10), &mut self.task)
            .await
            .expect("actual accept/driver owners drain")
            .expect("server join")
            .expect("server result");
        assert_eq!(drained, crate::HttpDrain::Complete);
    }
}
impl Drop for FixtureServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.abort();
    }
}
/// What each accepted connection of the owner has carried from a peer.
#[derive(Clone, Default)]
struct OwnerConnections(Arc<std::sync::Mutex<Vec<OwnerConnection>>>);
struct OwnerConnection {
    key: std::sync::Weak<dyn Send + Sync>,
    calls: std::collections::BTreeSet<PeerCall>,
}
/// `assignment`: the playback assignment this call registers its connection
/// with, if any.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PeerCall {
    path: String,
    assignment: Option<String>,
}
impl PeerCall {
    fn read(path: &str, body: &[u8]) -> Self {
        let relayed = [
            super::forwarding::CONTROL_PATH,
            super::forwarding::FORWARD_PATH,
        ];
        let assignment = relayed.contains(&path).then(|| {
            let wire: Value = serde_json::from_slice(body).expect("forwarded envelope");
            // Absent for an End and a cleanup Status, which register nothing.
            wire["ingress"]["registration_sequence"].as_u64()?;
            let incarnation = wire["authority"]["incarnation_id"].as_str();
            Some(incarnation.expect("forwarded assignment").to_owned())
        });
        Self {
            path: path.to_owned(),
            assignment: assignment.flatten(),
        }
    }
}
impl OwnerConnections {
    fn observe(&self, router: axum::Router) -> axum::Router {
        let served = self.clone();
        router.layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let served = served.clone();
                async move {
                    if !request.uri().path().starts_with("/internal/") {
                        return next.run(request).await;
                    }
                    let (parts, body) = request.into_parts();
                    let body = axum::body::to_bytes(body, 2 * 1024 * 1024)
                        .await
                        .expect("bounded peer request");
                    let key = parts
                        .extensions
                        .get::<crate::SharingConnectionCancellation>()
                        .expect("accepted connection")
                        .ownership_key();
                    served.record(key, PeerCall::read(parts.uri.path(), &body));
                    next.run(axum::extract::Request::from_parts(parts, body.into()))
                        .await
                }
            },
        ))
    }
    fn record(&self, key: std::sync::Weak<dyn Send + Sync>, call: PeerCall) {
        let mut connections = self.0.lock().expect("owner connections");
        // A held Weak keeps its allocation, so a key is never reused.
        if let Some(connection) = connections
            .iter_mut()
            .find(|connection| std::sync::Weak::ptr_eq(&connection.key, &key))
        {
            connection.calls.insert(call);
        } else {
            connections.push(OwnerConnection {
                key,
                calls: [call].into(),
            });
        }
    }
    /// The owner closes every connection registered with an assignment when
    /// that assignment retires, and any other request sharing the connection
    /// can be lost to that close. Returns the calls that registered one.
    fn assert_registered_ones_are_separate(&self) -> std::collections::BTreeSet<PeerCall> {
        let connections = self.0.lock().expect("owner connections");
        let mut registering = std::collections::BTreeSet::new();
        for connection in connections.iter() {
            let assignments: std::collections::BTreeSet<_> = connection
                .calls
                .iter()
                .map(|call| &call.assignment)
                .collect();
            if assignments.iter().all(|assignment| assignment.is_none()) {
                continue;
            }
            assert_eq!(
                assignments.len(),
                1,
                "a connection the owner closes also carried other calls: {:?}",
                connection.calls
            );
            registering.extend(connection.calls.iter().cloned());
        }
        registering
    }
}
struct ClientDriver(tokio::task::JoinHandle<Result<(), hyper::Error>>);
impl Drop for ClientDriver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How long the ingress's join token and its non-serving fence last: longer
/// than the 20 minutes `.config/nextest.toml` allows any test in CI, so neither
/// ends under a slow one. A test bounds each wait, not its whole run.
const FIXTURE_LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ForwardingScenario {
    Ordinary,
    Clocked,
    OwnerRestart,
    OwnerRestartNaturalAck,
    OwnerRestartSameDriverEnd,
    /// AC-7: an affirmed Start the owner refuses, with and without the
    /// owner's refusal-stage capability.
    RefusedStage,
    /// The owner refuses a Start and settles it before the Start's own
    /// connection is checked, and again before it is registered.
    RefusedAfterSettlement,
    /// The owner's activation commits but its answer is lost, as a leader
    /// stall past the per-attempt Store bound delivers it.
    ActivationAnswerLost,
    /// The owner's preparation outlasts the peer liveness window.
    SlowPreparation,
}

/// Longer than a peer stays live on one heartbeat.
const PAST_PEER_LIVENESS: Duration = Duration::from_millis(
    plurx_core::cluster::timing::membership::NODE_REACHABLE_WINDOW_MS as u64 + 2_000,
);

/// The production shape across the Source cluster: a web player's range
/// caps through a receiver that affirms bounded ranges, Dolby Vision relay
/// and processed upgrades, arriving at an ingress that is not the owner. The
/// owner runs its growing copy; the receiver's Status after Start, the
/// playlist and the End all answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_http_cold_probe_and_same_driver_end_require_actual_closure() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::Ordinary,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_end_and_cleanup_status_survive_owner_restart() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::OwnerRestart,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_direct_end_drains_live_ingress_after_owner_restart() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::OwnerRestart,
        SourceFixtureMode::Direct,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_direct_ack_finishes_after_owner_restart() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::OwnerRestartNaturalAck,
        SourceFixtureMode::Direct,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_direct_end_on_registered_driver_retries_without_waiting_after_owner_restart(
) {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::OwnerRestartSameDriverEnd,
        SourceFixtureMode::Direct,
    ))
    .await;
}

/// A leader stall loses the answer of the owner's committed activation (the
/// lane failures of 2026-12-10: "replicated store operation timed out" at
/// activation_write, then 503 sharing_start_unresolved). The outcome is
/// unknown, not refused: the owner resolves it exactly and the Start answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_start_resolves_a_lost_activation_answer() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::ActivationAnswerLost,
        SourceFixtureMode::Encoded,
    ))
    .await;
}

/// The same through the growing range copy's own activation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_range_start_resolves_a_lost_activation_answer() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::ActivationAnswerLost,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}

/// A Start may take longer than a member stays live on one heartbeat. The
/// ingress authenticates the owner's reply against the owner's liveness when
/// it arrives, so the owner must keep heartbeating through the Start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_start_outlasts_the_peer_liveness_window() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::SlowPreparation,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}

/// S6/S7 across the Source cluster (ingress is not the owner, the incident
/// topology): a clocked Start is answered `startup_timeout` with
/// `Retry-After` on the viewer's clock by the ingress while the owner cannot
/// publish, and the same request then rejoins the owner's one entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_clocked_start_answers_not_yet_and_rejoins_the_owner_entry() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::Clocked,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}
/// The ordinary forwarded Start with a title that carries text subtitles, started with native
/// subtitles and a selected track, as the web player starts every such title.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_range_native_copy_start_status_playlist_and_end() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::Ordinary,
        SourceFixtureMode::RangeNativeCopy,
    ))
    .await;
}
/// A Dolby Vision title started by an affirming receiver through an ingress
/// that is not the owner. The owner's task starts from the fresh preparation,
/// which carries none of the receiver's headers: it must not read their
/// absence as a receiver that withheld Dolby Vision.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sharing_source_nonowner_dolby_vision_start_is_preserved_and_not_marked_withheld() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::Ordinary,
        SourceFixtureMode::DolbyVisionPreserved,
    ))
    .await;
}
/// AC-7 in the production shape: the ingress is not the owner. An affirmed
/// Start that the owner refuses is answered with the owner's stage while the
/// owner's current heartbeat advertises the capability; once that row is
/// stale (an owner rolled back to an older build), the same Start is answered
/// the same way with no stage, because the ingress sends no field.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forwarded_refusal_names_its_stage_only_through_a_capable_owner() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::RefusedStage,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}
/// The ingress registers its connection before it forwards the Start, and the
/// owner's work begins with that registration. Work that is refused at once
/// can seal the custody ledger before the forwarded Start is checked against
/// it, or before the Start registers its own connection. Either way the viewer
/// is answered with the refusal and its stage, not with the closed ledger.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forwarded_start_refused_before_it_registers_keeps_its_own_refusal() {
    let fixture_body_budget =
        crate::transcode::TranscodeManager::source_fixture_body_budget().await;
    Box::pin(actual_nonowner_forwarding(
        fixture_body_budget,
        ForwardingScenario::RefusedAfterSettlement,
        SourceFixtureMode::RangeCopy,
    ))
    .await;
}
/// Wait until the owner has sealed the ledger of its newest Start.
async fn newest_start_is_sealed(owner: &crate::state::AppState) {
    let assignment = owner
        .source_http_starts
        .entries
        .lock()
        .expect("owner Starts")
        .last()
        .and_then(|entry| super::ingress::actual_assignment(entry))
        .expect("the held Start's assignment");
    tokio::time::timeout(Duration::from_secs(30), async {
        while !super::ingress::custody_sealed(owner, &assignment).await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the refused Start seals its ledger");
}
async fn viewer_connection(
    ingress: std::net::SocketAddr,
) -> (
    hyper::client::conn::http2::SendRequest<axum::body::Body>,
    ClientDriver,
) {
    let socket = tokio::net::TcpStream::connect(ingress)
        .await
        .expect("actual outer H2 socket");
    let (sender, driver) =
        hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .handshake::<_, axum::body::Body>(hyper_util::rt::TokioIo::new(socket))
            .await
            .expect("actual H2 handshake");
    (sender, ClientDriver(tokio::spawn(driver)))
}
/// `fresh`: a new Start (its own request id), rather than the fixture's.
async fn affirmed_forwarded_start(
    sender: &mut hyper::client::conn::http2::SendRequest<axum::body::Body>,
    path: &str,
    worker: &super::RealSourceStartFixture,
    fresh: bool,
) -> (StatusCode, Value) {
    let body = if fresh {
        let mut recipe: Value = serde_json::from_slice(&worker.request).expect("canonical recipe");
        recipe["session"]["request_id"] = json!(uuid::Uuid::new_v4().to_string());
        serde_json::to_vec(&recipe).expect("fresh Start body")
    } else {
        worker.request.clone()
    };
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(path)
        .body(axum::body::Body::from(body))
        .expect("affirmed Start request");
    *request.headers_mut() = worker.headers.clone();
    request.headers_mut().insert(
        super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER,
        super::receiver_presentation::START_REFUSAL_RECEIVER_HEADER_VALUE
            .parse()
            .expect("affirmation header"),
    );
    let response = sender
        .send_request(request)
        .await
        .expect("forwarded affirmed Start");
    let status = response.status();
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 128 * 1024)
        .await
        .expect("refusal body");
    let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        panic!("typed refusal: {}", String::from_utf8_lossy(&bytes));
    });
    (status, body)
}
async fn ingress_sees_owner_capability(
    ingress: &crate::state::AppState,
    owner: &str,
    expected: bool,
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if ingress
                .store
                .source_start_refusal_stage_capable(owner)
                .await
                .is_ok_and(|capable| capable == expected)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the ingress replica applied the owner's capability row");
}
/// A new viewer connection needs a fresh exact Register. A timeout at
/// either member must leave the same driver usable for a subsequent read.
async fn member_budget_retries(
    ingress_address: std::net::SocketAddr,
    ingress: &crate::state::AppState,
    worker: &RealSourceStartFixture,
    entry: &SourceStartEntry,
    operation: &str,
    recipe: &Value,
) {
    use std::sync::atomic::Ordering;
    let (mut sender, _driver) = viewer_connection(ingress_address).await;
    let make_request = |ms: u32| {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("{operation}/resources"))
            .body(axum::body::Body::from(
                serde_json::to_vec(recipe).expect("playlist request"),
            ))
            .expect("resource");
        *request.headers_mut() = worker.headers.clone();
        request.headers_mut().insert("x-plurx-budget-ms", ms.into());
        request
    };
    let starts = &worker.state.source_http_starts;
    let calls = || starts.member_handler_calls.load(Ordering::Acquire);
    let retries = || {
        ingress
            .source_http_starts
            .signed_custody_retries
            .load(Ordering::Acquire)
    };
    let before = calls();
    let signed_before = retries();
    for stage in ["ledger", "authentication", "range"] {
        let gate = if stage == "ledger" {
            Some(
                entry
                    .registration_gate
                    .acquire(Instant::now() + Duration::from_secs(2))
                    .await
                    .expect("park exact Register"),
            )
        } else {
            None
        };
        let pause = match stage {
            "authentication" => Some(starts.member_auth_pause.arm("forward_auth")),
            "range" => Some(starts.member_range_pause.arm("forward_range")),
            _ => None,
        };
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            sender.send_request(make_request(800)),
        )
        .await
        .expect("member check bounded")
        .expect("member answer");
        if let Some(pause) = pause {
            assert!(pause.was_reached(), "{stage} reached");
            pause.release();
        }
        drop(gate);
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{stage}"
        );
        assert_eq!(response.headers()[axum::http::header::RETRY_AFTER], "1");
        let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 4096)
            .await
            .expect("typed retry");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).expect("retry JSON")["code"],
            crate::sharing_client::SOURCE_LIVE_RETRY_CODE,
            "{stage}"
        );
        assert_eq!(
            retries(),
            signed_before + 1,
            "exact signed custody reply verified"
        );
        assert_eq!(
            calls(),
            before,
            "expired {stage} must not reach owner handler"
        );
    }
    let response = sender
        .send_request(make_request(8000))
        .await
        .expect("same driver");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 1024 * 1024)
        .await
        .expect("subsequent delivery");
    assert!(bytes.starts_with(b"#EXTM3U"));
    assert_eq!(calls(), before + 1);

    // The playlist just proved registration on this physical driver. A
    // renewal now uses the signed CONTROL path, without a fresh Register.
    let mut status = recipe.clone();
    status.as_object_mut().expect("recipe").remove("resource");
    let renewal = || {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("{operation}/status"))
            .body(axum::body::Body::from(
                serde_json::to_vec(&status).expect("status body"),
            ))
            .expect("status");
        *request.headers_mut() = worker.headers.clone();
        request
            .headers_mut()
            .insert("x-plurx-budget-ms", 8000u32.into());
        request
    };
    let registry = &ingress.source_http_starts;
    let verified = || registry.verified_status_retries.load(Ordering::Acquire);
    let baseline = verified();
    for (index, ms) in [150u32, 800].into_iter().enumerate() {
        let pause = (ms == 800).then(|| starts.member_range_pause.arm("warm_status_range"));
        registry.next_status_budget_ms.store(ms, Ordering::Release);
        let reply = tokio::time::timeout(Duration::from_secs(2), sender.send_request(renewal()))
            .await
            .expect("owner answers inside the member clock")
            .expect("warm Status");
        if let Some(pause) = pause {
            assert!(pause.was_reached(), "post-authentication capability check");
            pause.release();
        }
        assert_eq!(registry.next_status_budget_ms.load(Ordering::Acquire), 0);
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply.headers()[axum::http::header::RETRY_AFTER], "1");
        let bytes = axum::body::to_bytes(axum::body::Body::new(reply.into_body()), 4096)
            .await
            .expect("typed Status retry");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).expect("JSON")["code"],
            crate::sharing_client::SOURCE_LIVE_RETRY_CODE
        );
        assert_eq!(
            verified(),
            baseline + index + 1,
            "exact member signature verified"
        );
        assert_eq!(calls(), before + 1, "expired Status never dispatched");
    }
    let response = sender
        .send_request(renewal())
        .await
        .expect("same warm driver");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 4 * 1024 * 1024)
        .await
        .expect("live Status");
    let confirmed = super::super::decode_source_start_response(&bytes, &worker.reference)
        .expect("actual live session");
    assert_eq!(json!(confirmed.response().session_id), status["session_id"]);
    assert_eq!(calls(), before + 2);
    assert_eq!(retries(), signed_before + 1);

    // A late failed ingress reference read permits cleanup only. Observe
    // the same unsealed owner with and without explicit End evidence over
    // the real signed hop. Preserve the old cleanup shape for legacy peers.
    for (affirmed, ending) in [(false, false), (true, false), (true, true)] {
        if ending {
            let mut owner = entry.ending.lock().unwrap();
            assert!(owner.is_none());
            *owner = Some(Arc::new(SourceEndOwner {
                task: Default::default(),
                changed: Default::default(),
                result: Default::default(),
            }));
        }
        // Recipe selection and the route fingerprint each read first.
        // Fail only the final read that selects cleanup-only forwarding.
        registry.fail_reference_read.store(3, Ordering::Release);
        let mut request = renewal();
        if affirmed {
            request.headers_mut().insert(
                crate::sharing_client::persistence::HEADER,
                "v1".parse().unwrap(),
            );
        }
        let reply = sender.send_request(request).await.expect("signed cleanup");
        assert_eq!(registry.fail_reference_read.load(Ordering::Acquire), 0);
        if ending {
            entry.ending.lock().unwrap().take();
        }
        let status = reply.status();
        assert!(!reply
            .headers()
            .contains_key("x-plurx-member-status-terminal"));
        assert_eq!(
            reply.headers().contains_key("retry-after"),
            affirmed && !ending
        );
        let bytes = axum::body::to_bytes(axum::body::Body::new(reply.into_body()), 4096)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if !affirmed {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["state"], "unresolved");
        } else if ending {
            assert_eq!(status, StatusCode::GONE);
            assert_eq!(body["code"], "ended");
            assert_eq!(body["persistence"], "terminal");
        } else {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["persistence"], "transient");
        }
    }
}

async fn actual_nonowner_forwarding(
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
    scenario: ForwardingScenario,
    mode: SourceFixtureMode,
) {
    let clocked = scenario == ForwardingScenario::Clocked;
    let refused_stage = scenario == ForwardingScenario::RefusedStage;
    let range = mode.copies();
    use plurx_core::{
        cluster::{membership::ClusterRole, migration::select_daemon_store_observing},
        config::Config,
    };
    // Reserve the real advertised endpoints before either startup; no SQL
    // membership/boot/key advertisements substitute for actual selected nodes.
    let worker_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("worker bind");
    let worker_address = worker_listener.local_addr().expect("worker address");
    let mut worker = real_source_start_fixture_at(mode, worker_listener, fixture_body_budget).await;
    // Exercise both actual node and sharing routes with the strict sharing
    // fallback once; the ordinary web-shell fallback is irrelevant here.
    let worker_router = super::super::router((*worker.state).clone())
        .reset_fallback()
        .merge(super::super::sharing::peer_router((*worker.state).clone()));
    let owner_connections = OwnerConnections::default();
    let worker_router = owner_connections.observe(worker_router);
    let mut worker_server = FixtureServer::spawn(
        Arc::clone(
            worker
                .startup_clock
                .as_ref()
                .expect("actual worker startup owner"),
        ),
        worker_router,
    );
    let ingress_directory = crate::test_tempdir().expect("isolated second member data");
    let ingress_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("ingress bind");
    let ingress_address = ingress_listener.local_addr().expect("ingress address");
    let token = worker
        .state
        .cluster
        .test_membership()
        .issue_token_for_role(FIXTURE_LIFETIME, ClusterRole::Voter)
        .await
        .expect("actual coordinator-issued admission token");
    let mut config = Config::default();
    config.storage.data_dir = ingress_directory.path().join("database");
    config.server.bind = ingress_address;
    config.cluster.artwork_url = format!("http://{ingress_address}");
    config.cluster.join_url = format!("http://{worker_address}");
    config.cluster.join_token_file = ingress_directory.path().join("join.token");
    std::fs::write(&config.cluster.join_token_file, token.token)
        .expect("local one-use fixture token");
    let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("second Raft port");
    let api = std::net::TcpListener::bind("127.0.0.1:0").expect("second API port");
    config.cluster.raft_bind = raft.local_addr().expect("Raft address");
    config.cluster.api_bind = api.local_addr().expect("API address");
    config.cluster.advertise_host = "localhost".into();
    // Keep the bound sockets: the voter serves on them, so no other socket
    // can take either port before it starts.
    config.cluster.listeners = plurx_core::config::ClusterListeners::owned(raft, api);
    let observation = Arc::new(
        crate::StartupObservationHttp::from_listener(ingress_listener)
            .expect("owned ingress observation listener"),
    );
    let mut selected = Box::pin(select_daemon_store_observing(
        &config,
        Some(&crate::cluster::StartupClockAdapter(observation.as_ref())),
    ))
    .await
    .expect("actual joined second voter");
    assert!(
        !config.cluster.join_token_file.exists(),
        "actual identity-bound Source ingress join token must be consumed by successful startup finalization before sharing admission"
    );

    assert!(Box::pin(selected.prepare_source_schema_before_serving())
        .await
        .expect("actual candidate startup"));
    let mut ingress = crate::http::source_actor_test_state();
    ingress.store = Arc::clone(&selected.store);
    ingress.replace_membership(selected.membership_manager());
    ingress.clock_observer = observation
        .observer()
        .await
        .expect("actual ingress clock observer");
    ingress.node_id = selected.identity.node_id.clone();
    ingress.catalogue = selected.catalogue_reader();
    ingress.replace_replication(selected.replication_monitor());
    ingress.media_sessions = crate::media_sessions::MediaSessionCoordinator::new(
        ingress.cluster.test_membership().clone(),
        Arc::clone(&ingress.store),
    );
    ingress.sharing = Arc::new(crate::sharing::SharingManager::new(
        Arc::clone(&selected.credential_key),
        config.storage.data_dir.clone(),
        config.sharing.clone(),
    ));
    ingress
        .cluster
        .test_membership()
        .set_ingress_custody_boot(Some(ingress.sharing.accepted_drivers.boot_id()));
    ingress
        .cluster
        .test_membership()
        .publish_ingress_custody_boot()
        .await
        .expect("actual ingress registry boot");
    let owner_member = worker.keep_placed().await;
    ingress
        .cluster
        .test_membership()
        .heartbeat()
        .await
        .expect("ingress current membership");
    // Both members keep their rosters current for as long as the test runs, as
    // two daemons do: one gone silent is refused by the sharing floor.
    let mut ingress_heartbeat =
        super::SourceFixtureMembershipOwner::start(ingress.cluster.test_membership().clone());
    // Follow actual Raft progress changes while the production sampler and
    // heartbeat publish bounded readiness. Never manufacture a progress row.
    let mut progress = selected
        .local_client()
        .expect("actual ingress local client")
        .local_db_raft_metrics()
        .expect("actual applied progress watch");
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let peers = ingress
                .cluster
                .test_membership()
                .cluster_access()
                .directory(None)
                .media_observation(true)
                .await
                .expect("actual bounded-ready media peer observation");
            if peers.iter().any(|peer| {
                peer.node_id == worker.state.node_id && peer.reachable && peer.http_base.is_some()
            }) {
                break;
            }
            assert!(
                progress.wait_for_change().await,
                "actual applied progress watch closed before Source placement readiness"
            );
        }
    })
    .await
    .expect("Source worker production passive/quorum placement readiness");
    assert_ne!(worker.state.node_id, ingress.node_id);
    assert_ne!(
        worker.state.sharing.accepted_drivers.boot_id(),
        ingress.sharing.accepted_drivers.boot_id()
    );
    // A real serving admission fence makes this ingress ineligible to produce.
    // Its public peer ingress and cleanup can still route to the serving worker.
    let _fence = ingress
        .cluster
        .test_fence()
        .begin_restart_preparation_until(
            u64::try_from(crate::state::clock_ms()).expect("positive clock")
                + FIXTURE_LIFETIME.as_millis() as u64,
        )
        .await
        .expect("actual non-serving ingress fence");
    assert!(!ingress.cluster.test_fence().accepting_new_media().await);
    let ingress_server = FixtureServer::spawn(
        Arc::clone(&observation),
        super::super::sharing::peer_router(ingress.clone())
            .merge(
                axum::Router::new()
                    .route(
                        crate::http::internal_clock::PATH,
                        axum::routing::get(crate::http::internal_clock::observation_snapshot),
                    )
                    .with_state(crate::http::internal_clock::ObservationContext {
                        clock: ingress.cluster.operations().clock(),
                        node_id: ingress.node_id.clone(),
                        observer: ingress.clock_observer.clone(),
                    }),
            )
            .merge(
                axum::Router::new()
                    .route(
                        crate::sharing_connection_custody::CLOSE_PATH,
                        axum::routing::post(crate::http::sharing_ingress_close::close_http)
                            .layer(axum::extract::DefaultBodyLimit::max(2048)),
                    )
                    .with_state(ingress.clone()),
            ),
    );
    let (mut sender, mut driver) = viewer_connection(ingress_address).await;
    let path = format!(
        "http://{ingress_address}/sharing/v1/items/{}/files/{}/sessions",
        worker.reference.item_id.as_str(),
        worker.reference.file_id.as_str()
    );
    if scenario == ForwardingScenario::RefusedAfterSettlement {
        worker
            .state
            .store
            .put_setting(plurx_core::store::keys::VOD_PRESENTATION, " 0 ")
            .await
            .expect("VOD presentation off");
        ingress_sees_owner_capability(&ingress, &worker.state.node_id, true).await;
        let starts = &worker.state.source_http_starts;
        for (point, slot) in [
            ("forwarded_start", &starts.forwarded_start_pause),
            ("start_registration", &starts.start_registration_pause),
        ] {
            let pause = slot.arm_for(point, Duration::from_secs(60));
            // Settling a refused Start closes its viewer's connection.
            let (mut sender, _driver) = viewer_connection(ingress_address).await;
            let settled = async {
                let held = pause.reached().await;
                newest_start_is_sealed(&worker.state).await;
                drop(held);
            };
            let ((status, refused), ()) = tokio::join!(
                affirmed_forwarded_start(&mut sender, &path, &worker, true),
                settled
            );
            assert_eq!(
                status,
                StatusCode::SERVICE_UNAVAILABLE,
                "{point}: {refused}"
            );
            assert_eq!(
                refused["code"], "sharing_start_unavailable",
                "{point}: {refused}"
            );
            assert_eq!(
                refused["stage"], "growing.start_budget",
                "{point}: {refused}"
            );
        }
        drop(sender);
        drop(driver);
        ingress_server.finish().await;
        worker_server.finish().await;
        ingress_heartbeat.finish().await;
        selected
            .shutdown()
            .await
            .expect("second actual voter shutdown");
        worker.shutdown().await;
        return;
    }
    if refused_stage {
        // The owner's start is refused: VOD presentation is off.
        worker
            .state
            .store
            .put_setting(plurx_core::store::keys::VOD_PRESENTATION, " 0 ")
            .await
            .expect("VOD presentation off");
        let owner = worker.state.node_id.clone();
        // Its heartbeats stamp the capability.
        ingress_sees_owner_capability(&ingress, &owner, true).await;
        let (status, named) = affirmed_forwarded_start(&mut sender, &path, &worker, false).await;
        assert!(!status.is_success(), "{named}");
        let stage = named["stage"].as_str().unwrap_or_else(|| {
            panic!("a capable owner names the stage: {named}");
        });
        assert!(super::SOURCE_START_STAGES.contains(&stage), "{named}");
        // The owner rolls back to an older build: its heartbeats go on, but
        // they no longer stamp the capability.
        let client = selected
            .local_client()
            .expect("actual ingress local client");
        client
            .execute(
                format!(
                    "CREATE TRIGGER fixture_older_owner_build \
                     BEFORE INSERT ON cluster_node_capabilities \
                     WHEN NEW.node_id='{owner}' AND NEW.capability='{}' \
                     BEGIN SELECT RAISE(IGNORE); END",
                    plurx_core::store::sharing_source_sessions::SOURCE_START_REFUSAL_STAGE_CAPABILITY
                ),
                hiqlite::params!(),
            )
            .await
            .expect("older owner build");
        owner_member.beat().await;
        ingress_sees_owner_capability(&ingress, &owner, false).await;
        // Settling the refused Start closes every connection registered with
        // it, the viewer's own included. That is the custody contract, so the
        // viewer sends its next Start on a new connection.
        tokio::time::timeout(Duration::from_secs(30), &mut driver.0)
            .await
            .expect("the refused Start's viewer connection closes")
            .expect("viewer connection task")
            .expect("a graceful close");
        let (mut sender, driver) = viewer_connection(ingress_address).await;
        // A new Start, refused the same way, so only the capability differs.
        let (again, unnamed) = affirmed_forwarded_start(&mut sender, &path, &worker, true).await;
        assert_eq!(again, status, "{unnamed}");
        assert_eq!(unnamed["code"], named["code"], "{unnamed}");
        assert!(unnamed.get("stage").is_none(), "{unnamed}");
        let starts = owner_connections.assert_registered_ones_are_separate();
        assert_eq!(starts.len(), 2, "both Starts registered: {starts:?}");
        drop(sender);
        drop(driver);
        ingress_server.finish().await;
        worker_server.finish().await;
        ingress_heartbeat.finish().await;
        selected
            .shutdown()
            .await
            .expect("second actual voter shutdown");
        worker.shutdown().await;
        return;
    }
    if clocked {
        // The owner cannot publish while its software capacity is held.
        let hold = worker
            .state
            .transcode
            .test_hold_source_software_capacity()
            .expect("owner capacity held");
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(&path)
            .body(axum::body::Body::from(worker.request.clone()))
            .expect("clocked Start request");
        *request.headers_mut() = worker.headers.clone();
        request.headers_mut().insert(
            super::super::hls::STARTUP_REMAINING_HEADER,
            axum::http::HeaderValue::from_static("1500"),
        );
        let began = Instant::now();
        let response = sender
            .send_request(request)
            .await
            .expect("forwarded clocked Start");
        let status = response.status();
        let retry_after = response.headers().get("retry-after").cloned();
        let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 128 * 1024)
            .await
            .expect("not-yet body");
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let reply: Value = serde_json::from_slice(&bytes).expect("typed not-yet");
        assert_eq!(reply["code"], "startup_timeout");
        assert_eq!(
            retry_after.as_ref().and_then(|v| v.to_str().ok()),
            Some("1")
        );
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "the ingress answers on the viewer's clock, not the owner's 305 s"
        );
        drop(hold);
    }
    let lost_answer = (scenario == ForwardingScenario::ActivationAnswerLost).then(|| {
        let recipe: Value = serde_json::from_slice(&worker.request).expect("canonical recipe");
        let request_id = recipe["session"]["request_id"]
            .as_str()
            .expect("request ID")
            .to_owned();
        plurx_core::store::HiqliteAuthStore::validation_lose_source_activation_answer(&request_id);
        request_id
    });
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(&path)
        .body(axum::body::Body::from(worker.request.clone()))
        .expect("Start request");
    let mut request = request;
    *request.headers_mut() = worker.headers.clone();
    let slow = (scenario == ForwardingScenario::SlowPreparation).then(|| {
        worker
            .state
            .source_http_starts
            .preparation_finished_pause
            .arm_for("slow_owner_preparation", PAST_PEER_LIVENESS * 2)
    });
    // A Start answered before the hold failed early; its own answer says why.
    let mut held_past_liveness = false;
    let response = {
        let mut start = std::pin::pin!(sender.send_request(request));
        let mut early = None;
        if let Some(preparation) = &slow {
            tokio::select! {
                answer = &mut start => early = Some(answer),
                held = preparation.reached() => {
                    tokio::time::sleep(PAST_PEER_LIVENESS).await;
                    held.release();
                    held_past_liveness = true;
                }
            }
        }
        match early {
            Some(answer) => answer,
            None => start.await,
        }
    }
    .expect("actual forwarded Start");
    let start_status = response.status();
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), 4 * 1024 * 1024)
        .await
        .expect("Start envelope");
    assert_eq!(
        start_status,
        StatusCode::OK,
        "actual forwarded Source Start response: {}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        held_past_liveness,
        slow.is_some(),
        "a slow Start is answered only after its hold"
    );
    if let Some(request_id) = &lost_answer {
        assert!(
            !plurx_core::store::HiqliteAuthStore::validation_source_activation_answer_loss_pending(
                request_id
            ),
            "the owner's committed activation answer was lost and resolved"
        );
    }
    let direct = matches!(mode, SourceFixtureMode::Direct);
    let (hls, incarnation, session_id, epoch) = if direct {
        let start = crate::http::sharing_direct_wire::DecodedSourceDirectStart::parse(
            &bytes,
            &worker.reference,
        )
        .expect("strict forwarded direct Start");
        (
            None,
            start.incarnation_id(),
            start.direct().session_id.clone(),
            start.direct().control_epoch,
        )
    } else {
        let start = super::super::decode_source_start_response(&bytes, &worker.reference)
            .expect("strict Source envelope");
        let incarnation = start.incarnation_id();
        let session_id = start.response().session_id.clone();
        let epoch = i64::try_from(
            start
                .response()
                .control
                .as_ref()
                .expect("Source control")
                .control_epoch,
        )
        .expect("bounded Source epoch");
        (Some(start), incarnation, session_id, epoch)
    };
    let mut recipe: Value = serde_json::from_slice(&worker.request).expect("canonical recipe");
    let request_id = recipe["session"]["request_id"]
        .as_str()
        .expect("request ID")
        .to_owned();
    recipe["incarnation_id"] = json!(incarnation);
    recipe["session_id"] = json!(session_id);
    recipe["control_epoch"] = json!(epoch);
    let entry = worker
        .state
        .source_http_starts
        .entries
        .lock()
        .expect("actual registry")
        .first()
        .cloned()
        .expect("worker-owned invocation");
    let owned = entry
        .wait(Instant::now() + Duration::from_secs(1))
        .await
        .expect("actual retained worker");
    assert_eq!(owned.assignment.owner_node_id(), worker.state.node_id);
    assert_eq!(
        worker
            .state
            .source_http_starts
            .entries
            .lock()
            .expect("actual registry")
            .len(),
        1,
        "the retry rejoined the owner's one entry (clocked={clocked})"
    );
    assert!(
        ingress
            .source_http_starts
            .entries
            .lock()
            .expect("ingress registry")
            .is_empty(),
        "routing metadata cannot adopt an actor"
    );
    let operation = format!("{path}/{request_id}");
    if let Some(decoded) = hls.as_ref() {
        // The session's own playlist: the media playlist for an SDR copy, the
        // master for native subtitles or an HDR or Dolby Vision range.
        let resource = decoded
            .response()
            .playlist_url
            .strip_prefix(&format!("/api/v1/hls/{}/", decoded.response().session_id))
            .expect("session playlist")
            .to_owned();
        if matches!(mode, SourceFixtureMode::DolbyVisionPreserved) {
            assert_eq!(
                decoded.response().delivered_dynamic_range.as_deref(),
                Some("dolby_vision")
            );
            assert!(
                !decoded
                    .response()
                    .plan_notes
                    .iter()
                    .any(|note| note == super::receiver_presentation::DOLBY_VISION_WITHHELD_NOTE),
                "an affirming receiver's forwarded Start is not marked withheld: {:?}",
                decoded.response().plan_notes
            );
            assert!(
                decoded.response().enhancement.is_some(),
                "the affirming receiver is sent the enhancement rows"
            );
        }
        if range {
            // The growing copy is a bounded view, presentable only to a client
            // and receiver that both affirmed ranges, as these did.
            assert!(!decoded.response().vod);
            assert!(
                super::receiver_presentation::response_presentable(decoded.response(), true, true),
                "a receiver that affirmed ranges accepts the Start"
            );
            // A receiver confirms every Start with a Status before it answers its
            // viewer; it must read the same published session back.
            let mut request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("{operation}/status"))
                .body(axum::body::Body::from(
                    serde_json::to_vec(&recipe).expect("status body"),
                ))
                .expect("status request");
            *request.headers_mut() = worker.headers.clone();
            let response = sender
                .send_request(request)
                .await
                .expect("forwarded status");
            let status = response.status();
            let bytes =
                axum::body::to_bytes(axum::body::Body::new(response.into_body()), 4 * 1024 * 1024)
                    .await
                    .expect("status envelope");
            assert_eq!(
                status,
                StatusCode::OK,
                "forwarded Source Status after Start: {}",
                String::from_utf8_lossy(&bytes)
            );
            let confirmed = super::super::decode_source_start_response(&bytes, &worker.reference)
                .expect("strict Source status envelope");
            assert_eq!(confirmed.incarnation_id(), decoded.incarnation_id());
            assert_eq!(
                confirmed.response().session_id,
                decoded.response().session_id
            );
        }
        recipe["resource"] = json!(resource);
        if matches!(mode, SourceFixtureMode::RangeNativeCopy)
            && scenario == ForwardingScenario::Ordinary
        {
            Box::pin(member_budget_retries(
                ingress_address,
                &ingress,
                &worker,
                &entry,
                &operation,
                &recipe,
            ))
            .await;
        }
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(format!("{operation}/resources"))
            .body(axum::body::Body::from(
                serde_json::to_vec(&recipe).expect("resource body"),
            ))
            .expect("resource request");
        *request.headers_mut() = worker.headers.clone();
        let response = sender
            .send_request(request)
            .await
            .expect("forwarded resource");
        let resource_status = response.status();
        let playlist =
            axum::body::to_bytes(axum::body::Body::new(response.into_body()), 1024 * 1024)
                .await
                .expect("protected playlist bytes");
        assert_eq!(
            resource_status,
            StatusCode::OK,
            "forwarded playlist: {}",
            String::from_utf8_lossy(&playlist)
        );
        assert!(playlist.starts_with(b"#EXTM3U"));
        recipe.as_object_mut().expect("object").remove("resource");
    }
    let natural_ack = scenario == ForwardingScenario::OwnerRestartNaturalAck;
    let same_driver_end = scenario == ForwardingScenario::OwnerRestartSameDriverEnd;
    if scenario == ForwardingScenario::OwnerRestart || natural_ack || same_driver_end {
        let known_body = serde_json::to_vec(&recipe).expect("exact cleanup body");
        worker_server.finish().await;
        let restarted = Box::pin(worker.restarted_state()).await;
        let listener = tokio::net::TcpListener::bind(worker_address)
            .await
            .expect("restart at the member's advertised address");
        let router = super::super::router((*restarted).clone())
            .reset_fallback()
            .merge(super::super::sharing::peer_router((*restarted).clone()));
        worker_server = FixtureServer::restart(listener, router);

        let request_with_body = |action, body: Vec<u8>| {
            let url = format!("{operation}/{action}");
            let headers = worker.headers.clone();
            async move {
                tests::actual_resource_request(ingress_address, false, &url, headers, body).await
            }
        };
        let request = |action| request_with_body(action, known_body.clone());
        assert_eq!(
            request("status").await.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "ordinary Status cannot revive the old owner"
        );
        assert_eq!(
            worker.held_source_bindings().await,
            1,
            "the ordinary status refusal leaves the old binding held"
        );
        let initial = restarted
            .store
            .source_ingress_custody(&owned.assignment)
            .await
            .expect("exact initial ledger")
            .expect("registered ingress");
        assert!(!initial.state.is_sealed());
        assert!(
            !driver.0.is_finished(),
            "the ingress connection is still live"
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let ack = forwarding::test_monitored_ack(&ingress, incarnation, &initial.state);
        let can_settle = direct || cfg!(any(target_os = "linux", windows));
        if natural_ack {
            // Closing the actual viewer socket delivers a signed ACK. This
            // scenario never sends End or starts the recovery watcher.
            driver.0.abort();
        } else if same_driver_end {
            let mut end = axum::http::Request::builder()
                .method("POST")
                .uri(format!("{operation}/end"))
                .body(axum::body::Body::from(known_body.clone()))
                .expect("End on the original registered connection");
            *end.headers_mut() = worker.headers.clone();
            tokio::time::timeout(Duration::from_secs(4), async {
                let response = sender
                    .send_request(end)
                    .await
                    .expect("same-driver End response");
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                let bytes =
                    axum::body::to_bytes(axum::body::Body::new(response.into_body()), 128 * 1024)
                        .await
                        .expect("same-driver End body");
                let refusal: Value = serde_json::from_slice(&bytes).expect("signed End refusal");
                assert_eq!(refusal["code"], "sharing_start_unresolved");
            })
            .await
            .expect("same-driver End replies before its own drain deadline");
        } else if can_settle {
            let mut receipt = None;
            for _ in 0..2 {
                let end = tokio::time::timeout(Duration::from_secs(25), async {
                    loop {
                        let response = request("end").await;
                        if response.status() == StatusCode::OK {
                            return response;
                        }
                        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .expect("forwarded End reaches terminal settlement after owner restart");
                let bytes = axum::body::to_bytes(end.into_body(), 128 * 1024)
                    .await
                    .expect("signed End through the ingress");
                let settled: Value = serde_json::from_slice(&bytes).expect("exact End receipt");
                assert_eq!(settled["incarnation_id"], json!(incarnation));
                assert_eq!(settled["state"], "settled");
                assert_eq!(settled["settled"], true);
                if let Some(first) = receipt.as_ref() {
                    assert_eq!(first, &settled, "forwarded End replay keeps its receipt");
                }
                receipt = Some(settled);
            }
            assert_eq!(worker.held_source_bindings().await, 0);
        } else {
            assert_eq!(
                request("end").await.status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            assert_eq!(worker.held_source_bindings().await, 1);
            let refused = restarted
                .store
                .source_ingress_custody(&owned.assignment)
                .await
                .expect("exact refused ledger")
                .expect("registered ingress");
            assert!(
                !refused.state.is_sealed(),
                "ineligible recovery cannot seal custody"
            );
            assert!(
                !driver.0.is_finished(),
                "ineligible recovery cannot drain the ingress"
            );
            // Qualify authenticated close and ACK independently of HLS writer
            // lifetime on macOS. Linux exercises the unsealed End path above.
            super::ingress::retire_custody(&restarted, &owned.assignment, deadline)
                .await
                .expect("Ops peer closes the fenced but live ingress");
        }
        let (receipt, acked) =
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), ack)
                .await
                .expect("driver joins and its production ACK is accepted");
        let acknowledged = restarted
            .store
            .source_ingress_custody(&owned.assignment)
            .await
            .expect("exact acknowledged ledger")
            .expect("registered ingress");
        let registration = super::ingress::registration(&acked).expect("registered driver");
        if acknowledged.state.contains_driver(&registration) {
            assert_eq!(
                acknowledged
                    .state
                    .clone()
                    .acknowledge(&registration, receipt.confirmation()),
                plurx_core::sharing_ingress_custody::CustodyMutation::Replay,
                "the replacement owner recorded the driver's own closure receipt"
            );
        } else {
            // A later registration compacts closed slots; the highwater
            // still fences the closed driver.
            assert!(
                acknowledged
                    .state
                    .registration_fenced_after_closure(&registration),
                "the replacement owner fences the closed driver"
            );
        }
        if natural_ack || same_driver_end {
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
                while worker.held_source_bindings().await != 0 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the closed ingress releases the Source binding without another End");
        }
        let mut other = recipe.clone();
        other["control_epoch"] = json!(epoch + 1);
        assert_eq!(
            request_with_body("status", serde_json::to_vec(&other).expect("other lineage"))
                .await
                .status(),
            StatusCode::CONFLICT,
        );
        let status = request("status").await;
        assert_eq!(status.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(status.into_body(), 128 * 1024)
            .await
            .expect("signed cleanup Status through the ingress");
        let status: Value = serde_json::from_slice(&bytes).expect("cleanup Status body");
        assert_eq!(
            status["state"],
            if can_settle { "settled" } else { "unresolved" }
        );
        assert_eq!(status["session_id"], json!(session_id));
        assert_eq!(status["control_epoch"], json!(epoch));

        // The joined driver and settled ledger prove transport closure.
        let joined = tokio::time::timeout(Duration::from_secs(4), &mut driver.0)
            .await
            .expect("the remote ingress driver joins");
        if natural_ack {
            assert!(joined
                .expect_err("the viewer driver was deliberately closed")
                .is_cancelled());
        } else {
            let _ = joined.expect("ingress client join");
        }
        let ledger = restarted
            .store
            .source_ingress_custody(&owned.assignment)
            .await
            .expect("read the exact ledger")
            .expect("ingress ledger");
        assert!(ledger.state.settled());
        drop(sender);
        ingress_server.finish().await;
        worker_server.finish().await;
        ingress_heartbeat.finish().await;
        selected.shutdown().await.expect("second voter shutdown");
        worker.shutdown().await;
        return;
    }
    let known_body = serde_json::to_vec(&recipe).expect("exact cleanup body");
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("{operation}/end"))
        .body(axum::body::Body::from(known_body.clone()))
        .expect("same-driver End");
    *request.headers_mut() = worker.headers.clone();
    let response = sender
        .send_request(request)
        .await
        .expect("bounded same-driver End");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    axum::body::to_bytes(axum::body::Body::new(response.into_body()), 128 * 1024)
        .await
        .expect("closing body");
    drop(sender);
    driver.0.abort();
    let _ = (&mut driver.0).await;
    // Actual socket closure and exact owner settlement, not row absence, allow
    // the stable retry to produce the final End receipt.
    // Same-driver End can retain an unresolved result while the detached
    // owner retries a close/ACK race. Only its actual settlement permits retry.
    tokio::time::timeout(Duration::from_secs(20), async {
        while owned.actor.settlement_status() != Some(Ok(())) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("actual retained owner settles after driver closure");
    let end = entry.end(Arc::clone(&worker.state));
    end.wait(Instant::now() + Duration::from_secs(15))
        .await
        .expect("actual owner closure and durable ACK");
    // Publish the settled owner now, not at its next periodic heartbeat, so
    // the new connection can reach the same eligible owner.
    tokio::time::timeout(Duration::from_secs(30), async {
        let membership = worker.state.cluster.test_membership();
        owner_member.beat().await;
        let owner_applied = membership
            .local_db_raft_metrics()
            .expect("actual owner applied progress")
            .snapshot()
            .last_applied_index
            .expect("committed owner heartbeat");
        let directory = ingress.cluster.directory();
        loop {
            if progress
                .snapshot()
                .last_applied_index
                .is_some_and(|index| index >= owner_applied)
                && directory
                    .peers(crate::cluster::Purpose::MediaWorkers)
                    .await
                    .expect("actual ingress media directory")
                    .find(owned.assignment.owner_node_id())
                    .is_some()
            {
                break;
            }
            assert!(progress.wait_for_change().await, "ingress progress closed");
        }
    })
    .await
    .expect("ingress observes the settled owner as an eligible media worker");
    let response = tests::actual_resource_request(
        ingress_address,
        false,
        &format!("{operation}/end"),
        worker.headers.clone(),
        known_body,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .expect("confirmed receipt");
    let receipt: Value = serde_json::from_slice(&bytes).expect("actual exact End receipt");
    assert_eq!(receipt["incarnation_id"], json!(incarnation));
    assert_eq!(receipt["reference"], json!(worker.reference));
    assert_eq!(receipt["settled"], json!(true));
    let registering = owner_connections.assert_registered_ones_are_separate();
    for path in [
        super::forwarding::CONTROL_PATH,
        super::forwarding::FORWARD_PATH,
    ] {
        assert!(
            registering.iter().any(|call| call.path == path),
            "{path} registered no connection: {registering:?}"
        );
    }
    ingress_server.finish().await;
    worker_server.finish().await;
    ingress_heartbeat.finish().await;
    selected
        .shutdown()
        .await
        .expect("second actual voter shutdown");
    worker.shutdown().await;
}

#[test]
fn sharing_source_forwarding_carries_the_dolby_vision_affirmation() {
    use super::receiver_presentation::{internal_range, normalize_wire, select_persisted_recipe};
    let raw = serde_json::to_vec(&json!({"session":{"caps":{"transports":["hls","hls-bounded-range-v1"],"video":[{"codec":"hevc","dv_profiles":[8]}]}}}))
        .expect("raw");
    // The ingress applies the affirmation to the canonical body every
    // forwarded owner plans from: the affirmed recipe keeps its Dolby Vision
    // caps, the unaffirmed one has none, and neither carries a token an owner
    // of any version would refuse.
    for ready in [false, true] {
        for dolby_vision in [false, true] {
            let effective = normalize_wire(&raw, ready, dolby_vision).expect("effective");
            assert_eq!(internal_range(&effective).expect("closed tokens"), ready);
            let value: serde_json::Value = serde_json::from_slice(&effective).expect("json");
            assert_eq!(
                value["session"]["caps"]["video"][0]
                    .get("dv_profiles")
                    .is_some(),
                dolby_vision
            );
            // A later operation re-posts the raw public recipe; the retained
            // route's fingerprint selects the recipe it was planned with.
            let stored = super::ingress::fingerprint_recipe(&effective, ready);
            assert_eq!(
                select_persisted_recipe(&raw, &stored, false).expect("retained route"),
                effective
            );
        }
    }
}

//! Real SQLite-backed diagnostic snapshot ownership and retention regressions.
use super::{snapshot_support::*, Recorder};
use crate::dirs::Dirs;
use crate::http::{
    diagnostics::{capabilities, create, eligible, erase, peer, read},
    extract::AuthUser,
};
use crate::state::AppState;
use axum::{
    body::Bytes,
    http::{header, StatusCode},
    response::Response,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, Method},
};
use plurx_core::domain::{MediaSessionRoute, PlaybackEvent, User};
use plurx_core::{
    domain::MediaSessionActivation, playback_principal::PlaybackPrincipal, store::SqliteStore,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

struct Fixture {
    _root: tempfile::TempDir,
    state: AppState,
    user: User,
    other: User,
    admin: User,
}
impl Fixture {
    async fn new() -> Self {
        let root = crate::test_tempdir().expect("diagnostic fixture");
        let store = Arc::new(SqliteStore::open_in_memory().expect("SQLite"));
        use plurx_core::store::UserStore;
        let user = store
            .create_user("snapshot-viewer", "first-password-generation", false)
            .await
            .expect("viewer");
        let other = store
            .create_user("snapshot-other", "other-generation", false)
            .await
            .expect("other");
        let admin = store
            .create_user("snapshot-admin", "admin-generation", true)
            .await
            .expect("admin");
        let dirs = Dirs {
            artwork: root.path().join("artwork"),
            transcode: root.path().join("transcode"),
            cache: root.path().join("cache"),
            subs: root.path().join("subs"),
            runtime_cache: root.path().join("runtime"),
            renditions: root.path().join("renditions"),
        };
        for path in [
            &dirs.artwork,
            &dirs.transcode,
            &dirs.cache,
            &dirs.subs,
            &dirs.runtime_cache,
            &dirs.renditions,
        ] {
            std::fs::create_dir(path).expect("owned directory");
        }
        let state = AppState::new_unhooked(
            "diagnostics".into(),
            store,
            dirs,
            "diagnostic-node".into(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(16)),
        );
        Self {
            _root: root,
            state,
            user,
            other,
            admin,
        }
    }
    fn recorder(&self) -> Arc<Recorder> {
        crate::telemetry::diagnostics(Arc::clone(&self.state.store))
    }
    fn event(&self, user: &User, event: &str) {
        self.recorder().observe(&PlaybackEvent {
            user_id: Some(user.id),
            at_unix_ms: unix_ms(),
            event: event.into(),
            ms: Some(23),
            detail: Some("PRIVATE_PATH_AND_TOKEN_CANARY".into()),
            ..Default::default()
        });
    }
    async fn route(&self, owner: &str) -> MediaSessionRoute {
        let now = unix_ms();
        let activation = MediaSessionActivation {
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::new_v4().to_string(),
            principal: PlaybackPrincipal::LocalUser {
                user_id: self.user.id,
            },
            playback_id: uuid::Uuid::new_v4().to_string(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: owner.into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60_000,
            expected_desired_revision: None,
        };
        self.state
            .store
            .activate_media_session(&activation)
            .await
            .expect("durable route")
            .expect("new activation");
        self.state
            .store
            .settle_media_session_activation(
                &activation,
                plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                    publication_ready_at_ms: 0,
                },
                now,
            )
            .await
            .expect("confirm exact owner")
            .expect("confirmed route")
    }
    async fn start(&self, user: &User, body: Value) -> Result<Response, StatusCode> {
        create(
            AuthUser(user.clone()),
            State(self.state.clone()),
            Bytes::from(serde_json::to_vec(&body).expect("request")),
        )
        .await
    }
    async fn finish(&self) {
        self.state.shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.recorder().jobs_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("snapshot expiry owners observe shutdown");
    }
}
async fn document(response: Response) -> Value {
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let bytes = axum::body::to_bytes(response.into_body(), JOB_BYTES + 4096)
        .await
        .expect("response body");
    serde_json::from_slice(&bytes).expect("response JSON")
}
fn request() -> Value {
    json!({"incident_at_ms":unix_ms(),"window_ms":1000})
}
async fn status(result: Result<Response, StatusCode>, expected: StatusCode) {
    match result {
        Err(actual) => assert_eq!(actual, expected),
        Ok(_) => panic!("expected refusal {expected}"),
    }
}
async fn complete(f: &Fixture, user: &User, id: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let value = document(
                read(
                    AuthUser(user.clone()),
                    State(f.state.clone()),
                    Path(id.to_owned()),
                )
                .await
                .expect("owned snapshot"),
            )
            .await;
            if value["state"] != "pending" {
                return value;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("snapshot collection completes")
}

#[tokio::test]
async fn snapshots_collect_only_the_owner_and_delete_retires_the_owned_job() {
    let f = Fixture::new().await;
    f.event(&f.user, "stall");
    f.event(&f.other, "control_terminal");
    let capability = document(capabilities(State(f.state.clone())).await).await;
    assert_eq!(capability["snapshots"], true);
    assert_eq!(capability["max_window_ms"], 600_000);
    let response = f.start(&f.user, request()).await.expect("accepted");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let id = document(response).await["id"]
        .as_str()
        .expect("job id")
        .to_owned();
    let captured = complete(&f, &f.user, &id).await;
    assert_eq!(captured["state"], "complete");
    assert_eq!(captured["events"].as_array().expect("events").len(), 1);
    assert_eq!(captured["events"][0]["facts"]["state"], "stalled");
    assert!(!captured.to_string().contains("CANARY"));
    assert_eq!(captured["components"][1]["reason"], "not_requested");
    status(
        read(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            Path(id.clone()),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    status(
        erase(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            Path(id.clone()),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let mut new_generation = f.user.clone();
    new_generation.password_hash = "changed-password".into();
    status(
        read(
            AuthUser(new_generation),
            State(f.state.clone()),
            Path(id.clone()),
        )
        .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let job = f.recorder().retain_job(&f.user, &id);
    assert_eq!(
        erase(
            AuthUser(f.user.clone()),
            State(f.state.clone()),
            Path(id.clone())
        )
        .await
        .expect("delete")
        .status(),
        StatusCode::NO_CONTENT
    );
    assert!(job.is_cancelled());
    status(
        read(AuthUser(f.user.clone()), State(f.state.clone()), Path(id)).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    f.finish().await;
}

#[tokio::test]
async fn snapshots_validate_bounds_strict_json_and_admin_system_authority() {
    let f = Fixture::new().await;
    for body in [
        json!({"incident_at_ms":unix_ms(),"window_ms":600001}),
        json!({"incident_at_ms":unix_ms()+180000,"window_ms":1}),
        json!({"incident_at_ms":unix_ms()-1000000,"window_ms":1}),
        json!({"incident_at_ms":unix_ms(),"window_ms":1,"correlation":"arbitrary"}),
        json!({"incident_at_ms":unix_ms(),"window_ms":1,"related":[format!("s-{}", "0".repeat(64))]}),
        json!({"incident_at_ms":unix_ms(),"window_ms":1,"correlation":format!("s-{}", "0".repeat(64)), "related":["raw"]}),
        json!({"incident_at_ms":unix_ms(),"window_ms":1,"correlation":format!("s-{}", "0".repeat(64)), "related":vec![format!("s-{}", "1".repeat(64));8]}),
        json!({"incident_at_ms":unix_ms(),"window_ms":1,"unknown":true}),
    ] {
        status(f.start(&f.user, body).await, StatusCode::BAD_REQUEST).await;
    }
    status(
        create(
            AuthUser(f.user.clone()),
            State(f.state.clone()),
            Bytes::from_static(br#"{"incident_at_ms":1,"incident_at_ms":2,"window_ms":0}"#),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let mut body = request();
    body["include_system"] = true.into();
    status(f.start(&f.user, body.clone()).await, StatusCode::FORBIDDEN).await;
    let id = document(f.start(&f.admin, body).await.expect("admin request")).await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let value = complete(&f, &f.admin, &id).await;
    let events = value["events"].as_array().expect("system events");
    assert!(events
        .iter()
        .any(|e| e["domain"] == "coverage" && e["facts"]["phase"] == "readiness"));
    assert!(!value.to_string().contains("password"));
    f.finish().await;
}

#[tokio::test]
async fn correlation_requires_durable_route_receipt_and_missing_workers_are_explicit() {
    let f = Fixture::new().await;
    let route = f.route("missing-worker").await;
    let correlation = crate::transcode::session_log_id(&route.session_id);
    let recorder = f.recorder();
    recorder.observe(&PlaybackEvent {
        user_id: Some(f.user.id),
        at_unix_ms: unix_ms(),
        session_id: Some(route.session_id.clone()),
        event: "session_start".into(),
        ..Default::default()
    });
    recorder.assert_receipt_isolation(&f.user, &f.other, &correlation, &route);
    let mut body = request();
    body["correlation"] = correlation.clone().into();
    let id = document(f.start(&f.user, body).await.expect("correlated request")).await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let value = complete(&f, &f.user, &id).await;
    assert_eq!(value["state"], "partial");
    assert_eq!(value["components"][1]["reason"], "peer_unavailable");
    assert_eq!(value["events"][0]["facts"]["correlation"], correlation);
    let mut unknown = request();
    unknown["correlation"] = format!("s-{}", "0".repeat(64)).into();
    let id = document(
        f.start(&f.user, unknown)
            .await
            .expect("asynchronous unavailable context"),
    )
    .await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    assert_eq!(
        complete(&f, &f.user, &id).await["components"][0]["reason"],
        "context_unavailable"
    );
    f.finish().await;
}

#[tokio::test]
async fn retry_report_keeps_owned_refusals_after_teardown_without_leaking_capabilities() {
    let f = Fixture::new().await;
    let recorder = f.recorder();
    let mut first = f.route("private-worker").await;
    let second = f.route("private-worker").await;
    let unrelated = f.route("unrelated-worker").await;
    let mut foreign = f.route("foreign-worker").await;
    foreign.principal = PlaybackPrincipal::LocalUser {
        user_id: f.other.id,
    };
    let label = |r: &MediaSessionRoute| crate::transcode::session_log_id(&r.session_id);
    use axum::{
        body::Body, http::Request, middleware, response::IntoResponse, routing::get, Router,
    };
    use tower::ServiceExt;
    // Exercise the matched-route serving gate, including the response
    // extension left by typed rejections. Never read the response body.
    let app = Router::new()
        .route(
            "/api/v1/hls/{session}/{segment}",
            get(|headers: HeaderMap| async move {
                let (status, code) = match headers["x-test-case"].to_str().expect("case") {
                    "move" => (StatusCode::SERVICE_UNAVAILABLE, "media_owner_transition"),
                    "change" => (StatusCode::SERVICE_UNAVAILABLE, "response_state_changed"),
                    _ => (StatusCode::GONE, "media_session_ended"),
                };
                let mut response = (status, "private-details").into_response();
                response
                    .extensions_mut()
                    .insert(crate::http::error::ApiErrorCode::new(code));
                response
            }),
        )
        .layer(middleware::from_fn_with_state(
            f.state.clone(),
            crate::http::mutable_media_serving_gate,
        ));
    let refusal = |session: &str, case: &'static str| {
        let uri = format!("/api/v1/hls/{session}/segment.m4s?token=private-path");
        let service = app.clone();
        async move {
            let req = Request::builder()
                .uri(uri)
                .header("x-test-case", case)
                .body(Body::empty())
                .expect("request");
            let answer = service.oneshot(req).await.expect("infallible");
            assert_eq!(
                answer.status().as_u16(),
                if case == "gone" { 410 } else { 503 }
            );
        }
    };
    recorder.playback_refusal(
        &first.session_id,
        "GET",
        500,
        Some("private-details"),
        Duration::ZERO,
    );
    for route in [&first, &second, &foreign, &unrelated] {
        recorder.route(route);
    }
    refusal(&first.session_id, "move").await;
    first.state = "ended".into();
    first.terminal_reason = Some("private-path".into());
    recorder.route(&first);
    recorder.route(&first);
    refusal(&first.session_id, "gone").await;
    refusal(&second.session_id, "change").await;
    recorder.producer_ended(&second.session_id, "control_expired");
    recorder.producer_ended(&foreign.session_id, "revoked");
    refusal(&second.session_id, "gone").await;
    recorder.playback_refusal(
        &unrelated.session_id,
        "GET",
        401,
        Some("private-details"),
        Duration::ZERO,
    );
    recorder.playback_refusal(
        &foreign.session_id,
        "GET",
        403,
        Some("private-details"),
        Duration::ZERO,
    );
    // Even a same-user beacon containing another session label is not proof.
    recorder.observe(&PlaybackEvent {
        user_id: Some(f.user.id),
        at_unix_ms: unix_ms(),
        session_id: Some(foreign.session_id.clone()),
        event: "stall".into(),
        ..Default::default()
    });
    let mut body = request();
    body["window_ms"] = 600000.into();
    body["correlation"] = label(&second).into();
    body["related"] = json!([label(&first), label(&foreign)]);
    body["include_terminal_cause"] = true.into();
    let job = document(f.start(&f.user, body).await.expect("snapshot")).await;
    let value = complete(&f, &f.user, job["id"].as_str().expect("id")).await;
    assert_eq!(value["state"], "partial");
    assert_eq!(value["components"][0]["reason"], "context_unavailable");
    let events = value["events"].as_array().expect("events");
    let failures: Vec<_> = events
        .iter()
        .filter(|e| e["domain"] == "network")
        .map(|e| {
            let facts = &e["facts"];
            assert!(facts["duration_ms"].is_u64());
            json!([facts["correlation"], facts["status"], facts["code"]])
        })
        .collect();
    assert_eq!(
        json!(failures),
        json!([
            [label(&first), 503, "media_owner_transition"],
            [label(&first), 410, "media_session_ended"],
            [label(&second), 503, "response_state_changed"],
            [label(&second), 410, "media_session_ended"]
        ])
    );
    let ends: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "terminal")
        .map(|e| {
            let facts = &e["facts"];
            json!([facts["correlation"], facts["terminal_cause"]])
        })
        .collect();
    assert_eq!(
        json!(ends),
        json!([
            [label(&first), "unknown"],
            [label(&second), "control_expired"]
        ])
    );
    let encoded = value.to_string();
    for secret in [
        &first.session_id,
        &second.session_id,
        &label(&unrelated),
        &label(&foreign),
        &first.owner_node_id,
        "private-path",
        "private-details",
    ] {
        assert!(!encoded.contains(secret));
    }
    f.finish().await;
}

#[tokio::test]
async fn terminal_cause_is_typed_and_legacy_reports_still_decode() {
    let f = Fixture::new().await;
    let mut route = f.route("worker").await;
    let recorder = f.recorder();
    recorder.route(&route);
    route.state = "ended".into();
    route.terminal_reason = Some("superseded".into());
    recorder.route(&route);
    for opt_in in [false, true] {
        let mut body = request();
        body["correlation"] = crate::transcode::session_log_id(&route.session_id).into();
        if opt_in {
            body["include_terminal_cause"] = true.into();
        }
        let job = document(f.start(&f.user, body).await.expect("job")).await;
        let value = complete(&f, &f.user, job["id"].as_str().expect("job id")).await;
        let terminal = value["events"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|event| event["kind"] == "terminal")
            .expect("terminal after release");
        assert_eq!(
            terminal["facts"].get("terminal_cause"),
            opt_in.then(|| json!("superseded")).as_ref()
        );
    }
    f.finish().await;
}

#[tokio::test]
async fn snapshot_quotas_are_per_user_and_expired_jobs_cancel_without_releasing_new_ones() {
    let f = Fixture::new().await;
    for _ in 0..2 {
        f.start(&f.user, request())
            .await
            .expect("two simultaneous jobs");
    }
    status(
        f.start(&f.user, request()).await,
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    let recorder = f.recorder();
    let ids = recorder.snapshot_ids();
    for id in ids {
        erase(AuthUser(f.user.clone()), State(f.state.clone()), Path(id))
            .await
            .expect("retire");
    }
    let response = f
        .start(&f.user, request())
        .await
        .expect("third start in five minutes");
    let id = document(response).await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    erase(AuthUser(f.user.clone()), State(f.state.clone()), Path(id))
        .await
        .expect("retire third");
    status(
        f.start(&f.user, request()).await,
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    f.start(&f.other, request())
        .await
        .expect("another viewer has its own quota");
    assert_expiry(&f.user, &f.other);
    f.finish().await;
}

#[tokio::test]
async fn local_projection_prunes_age_and_prefers_important_events_under_pressure() {
    let f = Fixture::new().await;
    let recorder = f.recorder();
    recorder.observe(&PlaybackEvent {
        user_id: Some(f.user.id),
        at_unix_ms: unix_ms() - 700000,
        event: "ttff".into(),
        ..Default::default()
    });
    f.event(&f.user, "control_terminal");
    assert_eq!(
        recorder.history_len(),
        1,
        "expired event removed before insertion"
    );
    for _ in 0..9000 {
        f.event(&f.user, "ttff");
    }
    recorder.assert_pressure_projection(&f.user);
    f.finish().await;
}

#[tokio::test]
async fn peer_snapshot_refuses_unsigned_requests_before_exposing_local_history() {
    let f = Fixture::new().await;
    f.event(&f.user, "stall");
    status(
        peer(
            State(f.state.clone()),
            HeaderMap::new(),
            Bytes::from_static(b"{}"),
        )
        .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert!(eligible(&Method::GET, "/api/v1/diagnostics/capabilities"));
    assert!(!eligible(&Method::PUT, "/api/v1/diagnostics/snapshots"));
    f.finish().await;
}

// A historical report is a server read. The reporting browser and its
// administrator need never have played the affected file.
#[tokio::test]
async fn admin_history_recovers_two_tv_retries_ten_hours_later() {
    use crate::diagnostics::incident_history;
    use plurx_core::domain::PlaybackEventQuery;
    let f = Fixture::new().await;
    let store = &f.state.store;
    let record = f.recorder();
    let mut labels = Vec::new();
    for code in ["media_owner_transition", "response_state_changed"] {
        let session = f.route("owned-server").await;
        record.route(&session);
        record.playback_refusal(
            &session.session_id,
            "GET",
            503,
            Some(code),
            Duration::from_millis(11),
        );
        record.producer_ended(&session.session_id, "control_expired");
        record.playback_refusal(
            &session.session_id,
            "GET",
            410,
            Some("media_session_ended"),
            Duration::from_millis(13),
        );
        labels.push(crate::transcode::session_log_id(&session.session_id));
    }
    crate::telemetry::drain_for_shutdown(store).await;
    let records = store
        .playback_events(&PlaybackEventQuery {
            event: Some("server_diagnostic".into()),
            limit: 50,
            ..Default::default()
        })
        .await
        .expect("durable evidence");
    assert_eq!(records.len(), 8);
    // Replay the actual writer's rows across the midnight UTC boundary.
    let now = unix_ms();
    let day = 86_400_000;
    let start = (now / day) * day - day + 16 * 3_600_000 + 47 * 60_000 + 44_000;
    let start = if now - start < 36_000_000 {
        start - day
    } else {
        start
    };
    let mut batch = vec![];
    for (label, when) in labels.iter().zip([start, start + 367_000]) {
        batch.push(PlaybackEvent {
            user_id: Some(f.user.id),
            session_id: Some(label.clone()),
            event: "start_attempt".into(),
            at_unix_ms: when - 25_000,
            extra: Some(json!({"client_build":"tvos/2958","private":"CANARY"}).to_string()),
            ua: Some("CANARY".into()),
            detail: Some("CANARY".into()),
            ..Default::default()
        });
        for row in records
            .iter()
            .filter(|e| e.session_id.as_ref() == Some(label))
        {
            let mut row = row.clone();
            let mut event: Value =
                serde_json::from_str(row.extra.as_ref().expect("diagnostic fixture"))
                    .expect("diagnostic fixture");
            let offset = match event["facts"]["status"].as_u64() {
                Some(503) => 0,
                Some(410) => 2000,
                _ => 1000,
            };
            row.at_unix_ms = when + offset;
            event["utc"] = chrono::DateTime::from_timestamp_millis(row.at_unix_ms)
                .expect("diagnostic fixture")
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
                .into();
            row.extra = Some(event.to_string());
            batch.push(row);
        }
    }
    let other = crate::transcode::session_log_id("unrelated");
    batch.push(PlaybackEvent {
        session_id: Some(other.clone()),
        at_unix_ms: start + 8_000_000,
        event: "stall".into(),
        user_id: Some(f.other.id),
        ..Default::default()
    });
    store
        .record_playback_batch(&batch, &[])
        .await
        .expect("fixtures");
    let request = |from, to| Bytes::from(json!({"from_ms":from,"to_ms":to}).to_string());
    let body = request(start, start + 375_000);
    status(
        incident_history(&f.user, store.as_ref(), body.clone()).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    status(
        incident_history(&f.admin, store.as_ref(), request(start, start + 3_600_000)).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let value = document(
        incident_history(&f.admin, store.as_ref(), body.clone())
            .await
            .expect("admin"),
    )
    .await;
    assert_eq!(value["coverage"], "partial");
    assert_eq!(
        value["sessions"]
            .as_object()
            .expect("diagnostic fixture")
            .len(),
        2
    );
    for (label, code) in labels
        .iter()
        .zip(["media_owner_transition", "response_state_changed"])
    {
        let group = &value["sessions"][label];
        assert_eq!(group["device"], "Apple TV");
        let rows = group["events"].as_array().expect("diagnostic fixture");
        assert!(rows.iter().any(|r| r["facts"]["code"] == code));
        assert_eq!(
            rows.iter()
                .filter_map(|r| r["facts"]["status"].as_u64())
                .collect::<Vec<_>>(),
            vec![503, 410]
        );
        assert!(rows
            .iter()
            .any(|r| r["facts"]["terminal_cause"] == "control_expired"));
    }
    assert!(!value.to_string().contains("CANARY"));
    assert!(!value.to_string().contains(&other));
    for (from, coverage) in [(start + 2_000_000, "empty"), (now - 8 * day, "expired")] {
        let gap = document(
            incident_history(&f.admin, store.as_ref(), request(from, from + 120_000))
                .await
                .expect("coverage"),
        )
        .await;
        assert_eq!(gap["coverage"], coverage);
        assert_eq!(gap["sessions"], json!({}));
    }
    // A conflicting user-supplied beacon must not splice two accounts.
    let mut another = batch[0].clone();
    another.user_id = Some(f.other.id);
    store
        .record_playback_batch(&[another], &[])
        .await
        .expect("conflicting beacon");
    let isolated = document(
        incident_history(&f.admin, store.as_ref(), body.clone())
            .await
            .expect("read safe group"),
    )
    .await;
    assert_eq!(
        isolated["sessions"]
            .as_object()
            .expect("diagnostic fixture")
            .len(),
        1
    );
    assert!(isolated["sessions"].get(&labels[0]).is_none());
    store
        .put_setting("telemetry.retain_days", "0")
        .await
        .expect("disable telemetry");
    let disabled = document(
        incident_history(&f.admin, store.as_ref(), body)
            .await
            .expect("disabled"),
    )
    .await;
    assert_eq!(disabled["coverage"], "disabled");
    assert_eq!(disabled["sessions"], json!({}));
    f.finish().await;
}

#[tokio::test]
async fn empty_admin_capture_never_claims_complete_server_evidence() {
    let f = Fixture::new().await;
    let job = document(f.start(&f.admin, request()).await.expect("new report")).await;
    let value = complete(&f, &f.admin, job["id"].as_str().expect("id")).await;
    assert_eq!(value["state"], "partial");
    assert_eq!(value["components"][0]["reason"], "context_unavailable");
    f.finish().await;
}

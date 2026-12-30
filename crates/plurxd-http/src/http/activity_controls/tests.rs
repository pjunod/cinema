use super::*;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn admin_token(state: &AppState) -> String {
    let user = state
        .store
        .create_user("controls-admin", "hash", true)
        .await
        .expect("admin");
    let token = plurx_core::auth::generate_token().expect("token");
    state
        .store
        .create_token(&plurx_core::auth::hash_token(&token), user.id, None)
        .await
        .expect("token row");
    token
}

async fn post(app: &axum::Router, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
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
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[test]
fn a_control_runs_here_unless_it_names_another_node() {
    assert_eq!(route("node-a", None), Route::Local);
    assert_eq!(route("node-a", Some("")), Route::Local);
    assert_eq!(route("node-a", Some("node-a")), Route::Local);
    assert_eq!(
        route("node-a", Some("node-b")),
        Route::Remote("node-b".to_owned())
    );
}

#[test]
fn a_forwarded_refusal_keeps_its_code_and_sentence() {
    let refused = answer(Err(ApiError::typed(
        StatusCode::CONFLICT,
        "maintenance_preflight_unsafe",
        "maintenance is not safe for this target: the last voter",
    )));
    let wire: ControlAnswer =
        serde_json::from_slice(&serde_json::to_vec(&refused).expect("encode")).expect("decode");
    let error = from_answer(wire).expect_err("a refusal stays a refusal");
    assert_eq!(error.http_status(), StatusCode::CONFLICT);
    assert_eq!(error.code(), Some("maintenance_preflight_unsafe"));
    assert_eq!(
        error.refusal_text(),
        "maintenance is not safe for this target: the last voter"
    );

    let legacy = from_answer(answer(Err(ApiError::NotFound("process")))).expect_err("404");
    assert_eq!(legacy.http_status(), StatusCode::NOT_FOUND);
    assert_eq!(legacy.code(), Some("not_found"));

    let unknown = from_answer(ControlAnswer {
        status: 409,
        code: Some("a_code_from_a_newer_node".to_owned()),
        message: Some("why".to_owned()),
        body: None,
    })
    .expect_err("409");
    assert_eq!(unknown.code(), Some("conflict"));

    let ok = from_answer(answer(Ok(serde_json::json!({"ok": true})))).expect("ok");
    assert_eq!(ok["ok"], true);
}

#[test]
fn forwarded_controls_have_one_closed_wire_shape() {
    let request = ControlRequest {
        node_id: "node-b".to_owned(),
        control: Control::StopStream {
            kind: StreamKind::Direct,
            id: "direct-00".to_owned(),
        },
    };
    let wire = serde_json::to_value(&request).expect("encode");
    assert_eq!(
        wire,
        serde_json::json!({
            "node_id": "node-b",
            "control": {"action": "stop_stream", "kind": "direct", "id": "direct-00"}
        })
    );
    assert!(serde_json::from_value::<ControlRequest>(serde_json::json!({
        "node_id": "node-b",
        "control": {"action": "skip_producer"},
        "extra": 1
    }))
    .is_err());
}

#[tokio::test]
async fn intake_for_an_unknown_node_is_refused_without_touching_this_one() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let (status, body) = post(
        &app,
        &admin,
        "/api/v1/cluster/nodes/no-such-node/intake",
        serde_json::json!({"accepting": false}),
    )
    .await;
    // This fixture is a standalone server: no node can take its work, so
    // the refusal is `intake_needs_cluster` before any node lookup (it was
    // `node_not_found`, a 404 that named the wrong cause).
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "intake_needs_cluster");
    assert!(!state.cluster.maintenance_active());
}

#[tokio::test]
async fn a_stream_stop_for_an_unknown_node_is_refused() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let (status, body) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"node_id": "no-such-node", "kind": "session", "id": "s-1"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "node_not_found");
}

#[tokio::test]
async fn a_direct_play_stop_from_activity_ends_its_body_here() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let player = crate::delivery::Key::new(7, 42, Some("pb-1"));
    state
        .direct_plays
        .record(player.clone(), "paul", None, 42, 5);
    let body = state.direct_plays.body_stop(&player).expect("served");
    let stop_id = state.direct_plays.list()[0].stop_id.clone();

    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"node_id": state.node_id, "kind": "direct", "id": stop_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(body.is_cancelled());

    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"node_id": null, "kind": "direct", "id": stop_id}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    assert_eq!(reply["code"], "not_found");

    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"kind": "direct", "id": "s-not-a-direct-id"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
}

#[tokio::test]
async fn a_live_stop_takes_only_the_one_way_handle() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let id = crate::live_tv::live_stop_id("some-capability");
    assert!(crate::delivery::valid_stop_id(
        crate::live_tv::LIVE_STOP_PREFIX,
        &id
    ));
    assert!(!id.contains("some-capability"));
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"kind": "live", "id": id}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    let (status, _) = post(
        &app,
        &admin,
        "/api/v1/activity/streams/stop",
        serde_json::json!({"kind": "live", "id": "some-capability"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a capability is never a stop id"
    );
}

#[tokio::test]
async fn skip_reaches_the_title_in_progress_and_only_that_title() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/producer/skip",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing to skip: {reply}");

    let title = state
        .jobs
        .set_producing_for_test(Some(crate::state::ProducingNow {
            title: "A Film".to_owned(),
            reason: "in_progress".to_owned(),
            index: 1,
            total: 12,
        }))
        .await
        .expect("a title token");
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/producer/skip",
        serde_json::json!({"node_id": state.node_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(title.is_cancelled());
    assert!(
        !state.jobs.skip_producing_title().await,
        "one skip per title"
    );
    state.jobs.set_producing_for_test(None).await;
}

#[tokio::test]
async fn stop_pass_reaches_the_node_that_runs_it() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let admin = admin_token(&state).await;
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/producer/stop",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing to stop: {reply}");
    assert!(!state.jobs.producer_stop_requested());

    // Another node's pass is that node's to stop: the ingress only carries
    // the control there, and refuses a node that is not a member.
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/producer/stop",
        serde_json::json!({"node_id": "no-such-node"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    assert_eq!(reply["code"], "node_not_found");

    let title = state
        .jobs
        .set_producing_for_test(Some(crate::state::ProducingNow {
            title: "A Film".to_owned(),
            reason: "in_progress".to_owned(),
            index: 1,
            total: 12,
        }))
        .await
        .expect("a title token");
    let (status, reply) = post(
        &app,
        &admin,
        "/api/v1/activity/producer/stop",
        serde_json::json!({"node_id": state.node_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(state.jobs.producer_stop_requested());
    assert!(
        !title.is_cancelled(),
        "a stop lets the current title finish; only skip abandons it"
    );
    state.jobs.set_producing_for_test(None).await;

    let wire = serde_json::to_value(ControlRequest {
        node_id: "node-b".to_owned(),
        control: Control::StopProducer,
    })
    .expect("encode");
    assert_eq!(
        wire,
        serde_json::json!({"node_id": "node-b", "control": {"action": "stop_producer"}})
    );
}

#[tokio::test]
async fn controls_are_admin_only() {
    let (app, state) = crate::http::tests::test_app_with_state();
    let user = state
        .store
        .create_user("viewer", "hash", false)
        .await
        .expect("viewer");
    let token = plurx_core::auth::generate_token().expect("token");
    state
        .store
        .create_token(&plurx_core::auth::hash_token(&token), user.id, None)
        .await
        .expect("token row");
    for (uri, body) in [
        (
            "/api/v1/activity/streams/stop",
            serde_json::json!({"kind": "session", "id": "s-1"}),
        ),
        (
            "/api/v1/activity/processes/stop",
            serde_json::json!({"pid": 1}),
        ),
        (
            "/api/v1/activity/retained/release",
            serde_json::json!({"nonce": "x"}),
        ),
        (
            "/api/v1/activity/offline/stop",
            serde_json::json!({"id": "x"}),
        ),
        ("/api/v1/activity/producer/skip", serde_json::json!({})),
        ("/api/v1/activity/producer/stop", serde_json::json!({})),
        (
            "/api/v1/cluster/nodes/test-node/intake",
            serde_json::json!({"accepting": true}),
        ),
    ] {
        let (status, _) = post(&app, &token, uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}

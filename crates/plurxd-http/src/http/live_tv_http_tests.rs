//! Public Live TV reads and admission failures use actual saved settings.
use super::*;
use axum::response::IntoResponse;
use plurx_core::{domain::User, store::keys};
use serde_json::{json, Value};

async fn fixture() -> (AppState, User) {
    let state = crate::http::tests::test_state_without_router();
    let user = state
        .store
        .create_user("live-viewer", "unused", true)
        .await
        .expect("viewer");
    (state, user)
}

async fn refused<T>(result: Result<T, ApiError>, status: StatusCode) -> Value {
    let error = match result {
        Ok(_) => panic!("request unexpectedly succeeded"),
        Err(error) => error,
    };
    let response = error.into_response();
    assert_eq!(response.status(), status);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("error body");
    serde_json::from_slice(&bytes).expect("error JSON")
}

#[tokio::test]
async fn saved_disabled_live_tv_refuses_public_reads_and_starts_without_creating_intents() {
    let (state, user) = fixture().await;
    let error = refused(
        channels(AuthUser(user.clone()), State(state.clone())).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(error["code"], "live_tv_disabled");
    assert_eq!(error["retry"], "never");
    let error = refused(
        guide_document(
            AuthUser(user.clone()),
            State(state.clone()),
            axum::extract::Query(GuideQuery {
                from: None,
                hours: None,
            }),
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(error["code"], "live_tv_disabled");
    let error = refused(
        start_session(
            Path("7.1".into()),
            AuthUser(user.clone()),
            State(state.clone()),
            axum::http::HeaderMap::new(),
            None,
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(error["code"], "live_tv_disabled");
    let error = refused(
        issue_start(
            Path("7.1".into()),
            AuthUser(user.clone()),
            State(state.clone()),
            None,
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(error["code"], "live_tv_disabled");
    let error = refused(
        resume_start(Path("a".repeat(32)), AuthUser(user), State(state.clone())).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(error["code"], "live_tv_disabled");
    assert!(state
        .live_tv
        .resource_snapshot(0, "")
        .await
        .expect("ledger")
        .records
        .is_empty());
}

#[tokio::test]
async fn malformed_recovery_ids_are_rejected_before_any_owner_or_resource_lookup() {
    let (state, user) = fixture().await;
    for id in ["", "a", "../../private", "0123456789ABCDEF0123456789ABCDEF"] {
        for error in [
            refused(
                retire_start(
                    Path(id.into()),
                    AuthUser(user.clone()),
                    State(state.clone()),
                )
                .await,
                StatusCode::BAD_REQUEST,
            )
            .await,
            refused(
                resume_start(
                    Path(id.into()),
                    AuthUser(user.clone()),
                    State(state.clone()),
                )
                .await,
                StatusCode::BAD_REQUEST,
            )
            .await,
            refused(
                start_state(
                    Path(id.into()),
                    AuthUser(user.clone()),
                    State(state.clone()),
                )
                .await,
                StatusCode::BAD_REQUEST,
            )
            .await,
        ] {
            assert_eq!(error["code"], "invalid_request");
        }
    }
    state
        .store
        .put_setting(keys::LIVE_TV_ENABLED, "1")
        .await
        .expect("enable");
    let error = refused(
        start_session(
            Path("7.1".into()),
            AuthUser(user),
            State(state.clone()),
            axum::http::HeaderMap::new(),
            Some(Json(PublicLiveTvStart {
                playback: None,
                request_id: Some("../bad".into()),
            })),
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(error["code"], "invalid_request");
    assert!(state
        .live_tv
        .resource_snapshot(0, "")
        .await
        .expect("ledger")
        .records
        .is_empty());
}

#[tokio::test]
async fn enabled_guide_without_a_source_is_an_unavailable_document_and_readiness_stays_advisory() {
    let (state, user) = fixture().await;
    state
        .store
        .put_setting(keys::LIVE_TV_ENABLED, "1")
        .await
        .expect("enable");
    let Json(guide) = guide_document(
        AuthUser(user.clone()),
        State(state.clone()),
        axum::extract::Query(GuideQuery {
            from: Some(10_000),
            hours: Some(0),
        }),
    )
    .await
    .expect("renderable guide");
    assert_eq!(guide.freshness, crate::live_tv::GuideFreshness::Unavailable);
    assert_eq!(
        guide.window,
        GuideWindow {
            start: 10_000,
            end: 13_600
        }
    );
    assert!(guide.channels.is_empty());
    let Json(advisory) = guide_readiness(AdminUser(user.clone()), State(state.clone()))
        .await
        .expect("guide advisory");
    assert!(advisory.advisory);
    assert_eq!(advisory.source, "off");
    assert_eq!(advisory.programmes, 0);
    assert!(
        !advisory
            .checks
            .iter()
            .find(|check| check.id == "guide_source")
            .expect("source check")
            .ready
    );
    assert!(
        advisory
            .checks
            .iter()
            .find(|check| check.id == "outbound_host")
            .expect("no outbound request")
            .ready
    );
    assert_eq!(
        state
            .store
            .get_setting(keys::LIVE_TV_ENABLED)
            .await
            .expect("saved switch")
            .as_deref(),
        Some("1")
    );
    let error = refused(
        channels(AuthUser(user), State(state)).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        error["code"], "invalid_request",
        "LiveTvError::InvalidConfig uses the stable invalid_request wire code"
    );
    assert_eq!(error["retry"], "later");
    assert!(error["message"]
        .as_str()
        .expect("configuration diagnostic")
        .contains("HDHomeRun IPv4 address is required"));
}

#[tokio::test]
async fn cached_guide_reads_clip_the_window_and_generation_changes_discard_old_programmes() {
    let (state, user) = fixture().await;
    for (key, value) in [
        (keys::LIVE_TV_ENABLED, "1"),
        (keys::LIVE_TV_GUIDE_SOURCE, "hdhomerun"),
    ] {
        state.store.put_setting(key, value).await.expect("settings");
    }
    let start = crate::live_tv::unix_seconds();
    let programme =
        |at, title: &str| crate::live_tv::LiveTvProgramme::for_test(at, at + 1_800, title.into());
    state
        .live_tv
        .remember_relayed_guide(
            0,
            LiveTvGuide::fresh_for_test(
                "hdhomerun",
                start,
                GuideWindow {
                    start: start - 3_600,
                    end: start + 10_800,
                },
                start + 600,
                vec![crate::live_tv::LiveTvGuideChannel::for_test(
                    "7.1",
                    "7.1",
                    vec![
                        programme(start - 1_800, "Past"),
                        programme(start, "Current"),
                        programme(start + 1_800, "Next"),
                        programme(start + 3_600, "Later"),
                    ],
                )],
            ),
        )
        .await;
    let Json(clipped) = guide_document(
        AuthUser(user.clone()),
        State(state.clone()),
        axum::extract::Query(GuideQuery {
            from: Some(start),
            hours: Some(1),
        }),
    )
    .await
    .expect("cached guide");
    assert_eq!(clipped.freshness, crate::live_tv::GuideFreshness::Fresh);
    assert_eq!(
        clipped.channels[0]
            .programmes
            .iter()
            .map(|programme| programme.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Current", "Next"]
    );
    let Json(advisory) = guide_readiness(AdminUser(user.clone()), State(state.clone()))
        .await
        .expect("cached advisory");
    assert!(advisory.advisory);
    assert_eq!(advisory.programmes, 4);
    assert!(
        advisory
            .checks
            .iter()
            .find(|check| check.id == "guide_age")
            .expect("age")
            .ready
    );
    // Adopting cached guide bytes does not run the owner's refresh loop.
    // GuideCache::read takes scheduling evidence from its local loop state,
    // rather than trusting next_refresh_at carried inside the adopted bytes.
    let refresh = advisory
        .checks
        .iter()
        .find(|check| check.id == "guide_next_refresh")
        .expect("refresh scheduling observation");
    assert!(!refresh.ready);
    assert!(refresh.message.contains("has not completed a tick"));
    assert!(clipped.next_refresh_at.is_none());
    state
        .store
        .put_setting(keys::LIVE_TV_CONFIG_GENERATION, "1")
        .await
        .expect("new configuration");
    let Json(reconfigured) = guide_document(
        AuthUser(user),
        State(state),
        axum::extract::Query(GuideQuery {
            from: Some(start),
            hours: Some(1),
        }),
    )
    .await
    .expect("new generation document");
    assert_eq!(
        reconfigured.freshness,
        crate::live_tv::GuideFreshness::Unavailable
    );
    assert!(
        reconfigured.channels.is_empty(),
        "previous configuration cannot qualify a new guide"
    );
}

#[tokio::test]
async fn readiness_reports_missing_device_and_invalid_configuration_without_changing_saved_choices()
{
    let (state, user) = fixture().await;
    state
        .store
        .put_setting(keys::LIVE_TV_ENABLED, "1")
        .await
        .expect("enable");
    let Json(read) = readiness(AdminUser(user.clone()), State(state.clone()))
        .await
        .expect("readiness");
    assert!(!read.ready);
    assert!(read.enabled);
    assert!(read.snapshot.is_none());
    assert!(
        !read
            .checks
            .iter()
            .find(|check| check.id == "owner_network")
            .expect("device failure")
            .ready
    );
    assert!(
        !read
            .checks
            .iter()
            .find(|check| check.id == "worker_observations")
            .expect("worker failure")
            .ready
    );
    let Json(refreshed) = refresh_readiness(AdminUser(user.clone()), State(state.clone()))
        .await
        .expect("explicit readiness refresh");
    assert!(!refreshed.ready && refreshed.snapshot.is_none());
    state
        .store
        .put_setting(keys::LIVE_TV_MAX_SESSIONS, "0")
        .await
        .expect("invalid saved configuration");
    let Json(invalid) = readiness(AdminUser(user.clone()), State(state.clone()))
        .await
        .expect("invalid configuration remains inspectable");
    assert!(
        !invalid
            .checks
            .iter()
            .find(|check| check.id == "configuration")
            .expect("configuration error")
            .ready
    );
    assert!(
        !invalid
            .checks
            .iter()
            .any(|check| check.id == "owner_network"),
        "invalid configuration stops before the final owner exchange"
    );
    assert_eq!(
        state
            .store
            .get_setting(keys::LIVE_TV_ENABLED)
            .await
            .expect("saved switch")
            .as_deref(),
        Some("1")
    );
    state
        .store
        .put_setting(keys::LIVE_TV_GUIDE_SOURCE, "xmltv")
        .await
        .expect("XMLTV selected");
    let Json(guide) = guide_readiness(AdminUser(user), State(state))
        .await
        .expect("XMLTV readiness");
    assert_eq!(guide.source, "xmltv");
    assert!(
        !guide
            .checks
            .iter()
            .find(|check| check.id == "outbound_host")
            .expect("URL diagnostic")
            .ready
    );
    assert_eq!(
        serde_json::to_value(&guide).expect("advisory JSON")["advisory"],
        json!(true)
    );
}

/// The outage measured on a voter: 3.2 s without quorum, inside the grace.
const BRIEF_LOSS: Duration = Duration::from_millis(3_245);
const LIVE_SEGMENT: &[u8] = b"transport-stream";

/// The real router over an owner with one playing session and Live TV's own
/// fence loop, on a paused clock.
async fn playing_owner() -> (axum::Router, AppState, String) {
    let (app, state) = crate::http::tests::test_app_with_state();
    let capability = state.live_tv.publish_session_for_test(LIVE_SEGMENT);
    tokio::spawn(
        state
            .live_tv
            .authority()
            .serving_fence_loop(state.cluster.test_fence().subscribe()),
    );
    tokio::time::pause();
    tokio::time::sleep(Duration::from_millis(1)).await;
    (app, state, capability)
}

fn spawn_request(
    app: &axum::Router,
    method: &str,
    capability: &str,
    resource: &str,
) -> tokio::task::JoinHandle<(StatusCode, axum::body::Bytes)> {
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method(method)
        .uri(format!("/api/v1/live-tv/sessions/{capability}/{resource}"))
        .body(Body::empty())
        .expect("live request");
    let app = app.clone();
    tokio::spawn(async move {
        let response = app.oneshot(request).await.expect("live response");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("live body");
        (status, body)
    })
}

/// What a web player asks for while it plays, and what each answers.
const PLAYING_REQUESTS: [(&str, &str, StatusCode); 5] = [
    ("GET", "master.m3u8", StatusCode::OK),
    ("GET", "index.m3u8", StatusCode::OK),
    ("GET", "segment-000001.ts", StatusCode::OK),
    ("GET", "status", StatusCode::OK),
    ("PUT", "keepalive", StatusCode::NO_CONTENT),
];

/// A loss shorter than the session grace ended web playback: the server kept
/// the session and still answered its reads 503.
#[tokio::test]
async fn live_tv_requests_wait_out_a_loss_shorter_than_the_grace() {
    let (app, state, capability) = playing_owner().await;
    state.cluster.test_fence().validation_set_ready(false).await;
    let held = PLAYING_REQUESTS.map(|(method, resource, expected)| {
        (
            resource,
            expected,
            spawn_request(&app, method, &capability, resource),
        )
    });
    tokio::time::sleep(BRIEF_LOSS).await;
    for (resource, _, request) in &held {
        assert!(
            !request.is_finished(),
            "{resource} is neither served nor refused while authority is lost"
        );
    }
    state.cluster.test_fence().validation_set_ready(true).await;
    for (resource, expected, request) in held {
        let (status, body) = request.await.expect("held request");
        assert_eq!(status, expected, "{resource}: {body:?}");
        if resource == "segment-000001.ts" {
            assert_eq!(&body[..], LIVE_SEGMENT);
        }
    }
}

/// The hold is bounded by the grace: a longer loss still refuses, serves
/// nothing, and refuses later requests without another wait.
#[tokio::test]
async fn live_tv_requests_fail_when_a_loss_outlasts_the_grace() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (app, state, capability) = playing_owner().await;
    state.cluster.test_fence().validation_set_ready(false).await;
    let lost_at = tokio::time::Instant::now();
    let held = PLAYING_REQUESTS.map(|(method, resource, _)| {
        (resource, spawn_request(&app, method, &capability, resource))
    });
    for (resource, request) in held {
        let (status, _) = request.await.expect("held request");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{resource}");
    }
    let waited = lost_at.elapsed();
    assert!(
        waited >= grace && waited < grace + Duration::from_millis(50),
        "refused after {waited:?}, not at the {grace:?} grace"
    );

    let arrived = tokio::time::Instant::now();
    let (status, _) = spawn_request(&app, "GET", &capability, "index.m3u8")
        .await
        .expect("late request");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        arrived.elapsed(),
        Duration::ZERO,
        "nothing left to wait for"
    );

    // The session ended with the grace, so authority back does not revive it.
    state.cluster.test_fence().validation_set_ready(true).await;
    let (status, _) = spawn_request(&app, "GET", &capability, "index.m3u8")
        .await
        .expect("request after recovery");
    assert_eq!(status, StatusCode::GONE);
}

/// The capability is the only credential, so one that names no running session
/// cannot park a request for the length of the grace.
#[tokio::test]
async fn a_capability_with_no_session_is_refused_without_waiting() {
    let (app, state, capability) = playing_owner().await;
    let (owner, _) = capability.rsplit_once('.').expect("capability parts");
    let unknown = format!("{owner}.{}", uuid::Uuid::new_v4());
    state.cluster.test_fence().validation_set_ready(false).await;
    for dead in [unknown.as_str(), "nonsense"] {
        let arrived = tokio::time::Instant::now();
        let (status, _) = spawn_request(&app, "GET", dead, "index.m3u8")
            .await
            .expect("dead capability");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(arrived.elapsed(), Duration::ZERO);
    }
}

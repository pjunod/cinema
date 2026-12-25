//! Activity over real shared sessions: an actual voter, grant and Source
//! owner of each kind, read through the page's own handler.
use super::*;
use crate::http::extract::AuthUser;
use serde_json::Value;
use std::time::Duration;

fn reader(is_admin: bool) -> AuthUser {
    AuthUser(plurx_core::domain::User {
        id: 1,
        username: "reader".into(),
        password_hash: String::new(),
        is_admin,
        created_at: 0,
    })
}

/// The streams the page header counts.
async fn header_streams(fixture: &RealSourceStartFixture) -> usize {
    crate::http::system::activity(
        reader(false),
        axum::extract::State((*fixture.state).clone()),
    )
    .await
    .expect("activity summary")
    .0
    .iter()
    .filter(|activity| activity.kind == "stream")
    .filter_map(|activity| activity.count)
    .sum()
}

async fn detail(fixture: &RealSourceStartFixture, is_admin: bool) -> Value {
    crate::http::system::activity_detail(
        reader(is_admin),
        axum::extract::State((*fixture.state).clone()),
    )
    .await
    .expect("activity detail")
    .0
}

fn rows(detail: &Value) -> &[Value] {
    detail["deliveries"].as_array().expect("deliveries")
}

/// One shared session is one row that names the title, the server and the
/// viewer to an administrator, tells a household reader none of it, stops from
/// the page, and leaves with the reason an administrator's stop has.
async fn shared_session_is_listed_and_stops(mode: SourceFixtureMode, method: &str) {
    let mut fixture = real_source_start_fixture_with(mode, None).await;
    fixture.keep_fixture_membership_stable().await;
    assert!(rows(&detail(&fixture, true).await).is_empty());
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
    .expect("shared Start");
    assert_eq!(response.status(), StatusCode::OK);
    drop(
        axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("Start envelope"),
    );

    assert_eq!(header_streams(&fixture).await, 1);
    let admin = detail(&fixture, true).await;
    let [row] = rows(&admin) else {
        panic!("one shared stream is one row: {}", admin["deliveries"]);
    };
    assert_eq!(row["method"], method);
    assert_eq!(row["user"], "Shared viewer");
    assert_eq!(row["title"], "Shared playback");
    assert_eq!(row["shared"]["title"], "Actual HTTP Source");
    assert_eq!(row["shared"]["recipient_name"], "Actual B");
    assert_eq!(row["shared"]["library"], "Actual HTTP Source");
    assert_eq!(row["shared"]["open"], true);
    assert_eq!(row["shared"]["viewer"].as_str().expect("code").len(), 4);
    assert_eq!(row["stop_kind"], "shared");
    assert_eq!(row["stop_id"], row["shared"]["stop_id"]);

    let member = detail(&fixture, false).await;
    let [row] = rows(&member) else {
        panic!("a household reader still sees that something plays");
    };
    assert!(row.get("shared").is_none());
    assert_eq!(row["file_id"], 0);
    assert_eq!(row["item_id"], 0);
    assert!(row["stop_kind"].is_null() && row["stop_id"].is_null());
    for session in member["sessions"].as_array().expect("sessions") {
        assert_eq!(session["file_id"], 0);
        assert_eq!(session["item_id"], 0);
    }
    let text = member.to_string();
    assert!(!text.contains("Actual B") && !text.contains("source-s-"));

    let activities = fixture.state.transcode.source_shared_activities();
    let [activity] = activities.as_slice() else {
        panic!("one published owner");
    };
    let stopped = tokio::time::timeout(
        Duration::from_secs(60),
        fixture
            .state
            .transcode
            .stop_source_session(&activity.stop_id),
    )
    .await
    .expect("the stop settles");
    assert_eq!(stopped, Ok(true));
    assert!(rows(&detail(&fixture, true).await).is_empty());
    assert_eq!(header_streams(&fixture).await, 0);
    let route = fixture
        .state
        .store
        .media_session_route_by_incarnation(&activity.incarnation_id.to_string())
        .await
        .expect("route read")
        .expect("ended route");
    assert_eq!(route.state, "ended");
    assert_eq!(route.terminal_reason.as_deref(), Some("admin_stop"));
    assert_eq!(
        fixture
            .state
            .transcode
            .stop_source_session(&activity.stop_id)
            .await,
        Ok(false),
        "a stopped stream is gone, not stoppable twice"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_vod_is_one_named_row_that_stops() {
    shared_session_is_listed_and_stops(SourceFixtureMode::Encoded, "transcode").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_growing_copy_is_one_named_row_that_stops() {
    shared_session_is_listed_and_stops(SourceFixtureMode::RangeCopy, "hls-copy").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_direct_play_is_one_named_row_that_stops() {
    shared_session_is_listed_and_stops(SourceFixtureMode::Direct, "direct").await;
}

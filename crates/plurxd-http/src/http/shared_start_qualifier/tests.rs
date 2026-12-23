use super::*;

/// Every client document is a version 2 capability document the create
/// path accepts, and the set is the one the gate names.
#[test]
fn every_client_is_a_valid_capability_document() {
    let names: Vec<_> = CLIENTS.iter().map(|client| client.name).collect();
    assert_eq!(
        names,
        ["safari-macos", "chrome-hlsjs", "tvos", "ios", "android"]
    );
    for client in &CLIENTS {
        let caps = client.caps();
        assert_eq!(caps.v, plurx_core::playback::DeviceCaps::VERSION);
        assert!(!caps.is_empty(), "{}", client.name);
        assert!(
            crate::http::stream::validate_device_caps(&caps).is_ok(),
            "{}",
            client.name
        );
    }
}

/// What tells the clients apart for an HDR title: Safari, tvOS, iOS and
/// Android enumerate Dolby Vision profiles 5 and 8; Chrome over hls.js
/// presents HDR10 and enumerates none. Only the web players name a
/// transport, and only hls.js takes the short start window.
#[test]
fn the_clients_differ_as_their_players_do() {
    let dolby_vision = |name: &str| {
        let client = CLIENTS
            .iter()
            .find(|client| client.name == name)
            .expect("a known client");
        let mut profiles: Vec<u8> = client
            .caps()
            .video
            .iter()
            .flat_map(|entry| entry.dv_profiles.clone())
            .collect();
        profiles.sort_unstable();
        profiles.dedup();
        (profiles, client.transport)
    };
    assert_eq!(dolby_vision("safari-macos"), (vec![5, 8], Some("native")));
    assert_eq!(dolby_vision("chrome-hlsjs"), (vec![], Some("hlsjs")));
    for native in ["tvos", "ios", "android"] {
        assert_eq!(dolby_vision(native), (vec![5, 8], None), "{native}");
    }
    let chrome = CLIENTS[1].caps();
    assert!(chrome.video.iter().any(|entry| entry.codec == "hevc"
        && entry.present.contains(&plurx_core::playback::Transfer::Pq)));
}

/// A create body carries the asks the decision named, as a player's does.
#[test]
fn the_create_body_is_a_copy_start_for_that_client() {
    let body = create_body(&CLIENTS[1], None, 1_620.5);
    assert_eq!(body.copy, Some(true));
    assert_eq!(body.start, Some(1_620.5));
    assert_eq!(body.transport.as_deref(), Some("hlsjs"));
    assert_eq!(body.presentation.as_deref(), Some("vod"));
    assert!(body.caps.is_some() && body.request_id.is_some());
    assert_eq!(body.aac, None);
    assert_eq!(create_body(&CLIENTS[2], None, 0.0).transport, None);
}

/// The request an operator posts: unknown keys are refused, so a
/// misspelled scope cannot silently qualify the whole library.
#[test]
fn a_start_request_names_its_scope() {
    let start: StartRun =
        serde_json::from_str(r#"{"library_id":3,"scope":"hdr","file_ids":[1421]}"#)
            .expect("a start request");
    assert_eq!(start.scope, Scope::Hdr);
    assert_eq!(start.file_ids, [1421]);
    assert!(serde_json::from_str::<StartRun>(r#"{"library":3}"#).is_err());
    assert_eq!(
        serde_json::from_str::<StartRun>(r#"{"file_ids":[1]}"#)
            .expect("files only")
            .scope,
        Scope::All
    );
}

#[test]
fn stale_qualifier_follow_and_cleanup_cannot_affect_the_next_run() {
    let earlier = uuid::Uuid::new_v4();
    let current = uuid::Uuid::new_v4();
    let mut run = Run {
        id: Some(current),
        state: "running",
        stop: Some(CancellationToken::new()),
        ..Run::default()
    };

    assert!(matches!(
        run.check_id(Some(earlier)),
        Err(ApiError::Conflict(_))
    ));
    run.fail_if_running(earlier, 22);
    assert_eq!(run.state, "running");
    assert!(run.stop.is_some());
    assert!(run.check_id(Some(current)).is_ok());
    assert_eq!(run.snapshot("source", 0)["run_id"], current.to_string());

    run.fail_if_running(current, 23);
    assert_eq!(run.state, "failed");
    assert_eq!(run.ended_at_ms, Some(23));
    assert!(run.stop.is_none());
}

/// The qualifier is run beside a live library, so it promises to write
/// nothing to the replicated store: no Source session, lease, custody row or
/// recorded census. The title is a real HEVC file with no stored census on a
/// real voter, so the run measures one, reads the copy head and produces the
/// first window. A replicated write of any kind appends to the voter's log, so
/// a control write made after the run must be the log's next entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_qualifier_run_writes_nothing_to_the_replicated_store() {
    use crate::http::shared_source_playback::{real_source_start_fixture_with, SourceFixtureMode};
    let mut fixture =
        real_source_start_fixture_with(SourceFixtureMode::RangeDolbyVisionConverted, None).await;
    // Stops the roster heartbeat, the fixture's one periodic writer.
    fixture.keep_fixture_membership_stable().await;
    let state = (*fixture.state).clone();
    let admin = || {
        AdminUser(plurx_core::domain::User {
            id: 1,
            username: "operator".into(),
            password_hash: String::new(),
            is_admin: true,
            created_at: 0,
        })
    };
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(50));
    let probe = state.store.get_file_probe_json(1).await.expect("probe");
    let before = fixture.replicated_log_index().await;

    let bounded = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        // A starved runner can overrun the census or start budget, which is no
        // verdict on the title. Such a run is repeated; the log is held to
        // `before` across every attempt.
        let ended = loop {
            let (accepted, Json(first)) = start(
                admin(),
                State(state.clone()),
                Json(StartRun {
                    file_ids: vec![1],
                    // A native app: no browser preparation window applies.
                    clients: vec!["tvos".into()],
                    ..StartRun::default()
                }),
            )
            .await
            .expect("the run is accepted");
            assert_eq!(accepted, StatusCode::ACCEPTED);
            let run_id = serde_json::from_value(first["run_id"].clone()).expect("run id");
            let ended = loop {
                let Json(now) = status(
                    admin(),
                    State(state.clone()),
                    Query(Cursor {
                        run_id: Some(run_id),
                        after: 0,
                    }),
                )
                .await
                .expect("the run's status");
                if now["state"] != "running" {
                    break now;
                }
                pause().await;
            };
            if ended["state"] != "rig_limited" && ended["lines"][0]["census"] != "inconclusive" {
                break ended;
            }
            eprintln!("rig-limited qualifier run repeated: {ended}");
        };
        // The run did the work whose silence is being claimed.
        assert_eq!(ended["state"], "finished", "{ended}");
        assert_eq!(ended["lines"].as_array().map(Vec::len), Some(1), "{ended}");
        let line = &ended["lines"][0];
        assert_eq!(line["verdict"], "pass", "{line}");
        assert_eq!(line["census"], "measured", "{line}");
        assert!(line["first_window_media_ms"].as_u64() > Some(0), "{line}");

        assert_eq!(state.transcode.active_sessions().await, 0);
        assert_eq!(fixture.active_source_sessions().await, 0);
        assert_eq!(fixture.held_source_bindings().await, 0);
        assert_eq!(
            state.store.get_file_probe_json(1).await.expect("probe"),
            probe,
            "the measured census stays with the run"
        );

        state
            .store
            .put_setting("qualifier_write_control", "1")
            .await
            .expect("control write");
        // The voter publishes its log index shortly after the append.
        loop {
            let index = fixture.replicated_log_index().await;
            if index > before {
                break index;
            }
            pause().await;
        }
    });
    let control = bounded.await.expect("the run and its control write end");
    assert_eq!(
        control,
        before + 1,
        "the run appended to the replicated log before the control write"
    );
    fixture.shutdown().await;
}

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

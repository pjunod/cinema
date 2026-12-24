use super::*;

fn shared(viewer: &str) -> SharedPlayback {
    SharedPlayback {
        stop_id: format!("source-s-{}", "a".repeat(64)),
        title: "The film".into(),
        recipient_name: "Riley's server".into(),
        viewer: viewer.into(),
        library: Some("Films".into()),
        open: true,
        upgrade: None,
    }
}

fn row(shared: Option<SharedPlayback>) -> ActivityDelivery {
    ActivityDelivery {
        vod_observation: None,
        method: "direct".into(),
        presentation: None,
        user: SHARED_VIEWER_NAME.into(),
        file_id: 7,
        item_id: 9,
        title: SHARED_PLAYBACK_TITLE.into(),
        session_id: None,
        stop_id: None,
        started_unix: 100,
        idle_seconds: 0,
        delivered_bytes: None,
        delivered_bps: None,
        viewer: DeliveryViewer::default(),
        route: ActivityRoute::default(),
        shared,
    }
}

#[test]
fn viewer_codes_are_short_and_lengthen_only_to_tell_two_viewers_apart() {
    let mut rows = [
        shared("3F9A000000000001"),
        shared("3F9A000000000001"),
        shared("81C2AA0000000000"),
        shared("81C2AB0000000000"),
    ];
    show_viewer_codes(rows.iter_mut());
    assert_eq!(
        rows.map(|row| row.viewer),
        ["3F9A", "3F9A", "81C2AA", "81C2AB"],
        "one viewer's two streams share a code; two viewers never do"
    );
}

#[test]
fn a_viewer_code_is_one_way_and_belongs_to_one_share() {
    let activity = |grant: u128, key: &str| SourceSharedActivity {
        stop_id: String::new(),
        kind: SourceSharedKind::Direct,
        session_id: None,
        incarnation_id: uuid::Uuid::from_u128(1),
        grant_id: uuid::Uuid::from_u128(grant),
        viewer_key: key.into(),
        file_id: 7,
        item_id: 9,
        library_id: None,
        method: crate::delivery::Method::Direct,
        started_unix: 1,
        idle: std::time::Duration::ZERO,
        upgrade: None,
    };
    let key = "c".repeat(64);
    let code = viewer_code(&activity(1, &key));
    assert_eq!(code.len(), VIEWER_CODE_WIRE);
    assert!(!key.starts_with(&code.to_lowercase()));
    assert_eq!(code, viewer_code(&activity(1, &key)));
    assert_ne!(code, viewer_code(&activity(2, &key)));
    assert_ne!(code, viewer_code(&activity(1, &"d".repeat(64))));
}

/// An older node validates a row's own `stop_id` as a direct play or remux
/// handle and refuses the whole snapshot otherwise, so the shared handle may
/// only ever travel inside `shared`, a field that node ignores.
#[test]
fn a_shared_row_crosses_the_peer_wire_without_a_stop_id_an_older_node_refuses() {
    let wire = serde_json::to_value(row(Some(shared("3F9A000000000001")))).expect("row");
    assert!(wire.get("stop_id").is_none());
    assert_eq!(wire["user"], "Shared viewer");
    assert_eq!(wire["title"], "Shared playback");
    let decoded: ActivityDelivery = serde_json::from_value(wire.clone()).expect("decoded row");
    assert!(decoded.shared.expect("facts").bounded());

    let mut older = wire;
    older.as_object_mut().expect("row object").remove("shared");
    let decoded: ActivityDelivery = serde_json::from_value(older).expect("an older peer's row");
    assert!(decoded.shared.is_none());
    assert!(
        is_shared_row(None, &decoded.user, &decoded.title),
        "a row without facts is still known to be shared, so its ids are withheld"
    );
}

#[test]
fn shared_facts_from_a_peer_are_bounded() {
    let good = shared("3F9A000000000001");
    assert!(good.bounded());
    for bad in [
        SharedPlayback {
            stop_id: "direct-1".into(),
            ..good.clone()
        },
        SharedPlayback {
            viewer: "3F9A".into(),
            ..good.clone()
        },
        SharedPlayback {
            viewer: "<b>3F9A000000<".into(),
            ..good.clone()
        },
        SharedPlayback {
            title: "x".repeat(MAX_TITLE_BYTES + 1),
            ..good.clone()
        },
        SharedPlayback {
            recipient_name: "x".repeat(MAX_USER_BYTES + 1),
            ..good.clone()
        },
        SharedPlayback {
            library: Some("x".repeat(MAX_USER_BYTES + 1)),
            ..good.clone()
        },
        SharedPlayback {
            upgrade: Some("x".repeat(MAX_UPGRADE_BYTES + 1)),
            ..good
        },
    ] {
        assert!(!bad.bounded(), "{bad:?}");
    }
}

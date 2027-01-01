/// A create carries the ask it recorded, not one re-read at activation.
///
/// This is the difference the whole ordering rests on, and it is invisible
/// outside one window. `create` records the viewer's ask at its first step
/// and activates much later; an activation that re-read the ask instead of
/// carrying the recorded one would read back whatever has been asked for
/// *since* and agree with itself — advancing the pointer to a session built
/// for a selection the viewer has already left, which is the exact failure
/// the compare exists to prevent.
///
/// So the create is frozen between the two, the ask is moved underneath it,
/// and the activation has to refuse.
///
/// The control is not optional and its absence is why the first version of
/// this test was deleted rather than fixed: on a fixture that cannot serve
/// a create at all, "the create was refused" is true for reasons that have
/// nothing to do with the ask, and the test passes with the compare removed
/// entirely. The unraced create below has to be *accepted*, or the refusal
/// above means nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_create_is_refused_when_the_ask_moves_before_it_activates() {
    use plurx_core::playback::DesiredQuality;
    let (state, user, file_id) = servable_state().await;
    let playback = "moving-ask-player";

    // The control first, so a fixture that has stopped being servable
    // fails here rather than passing the refusal for the wrong reason.
    let control = create(
        crate::http::extract::AuthUser(user.clone()),
        State(state.clone()),
        AxPath(file_id),
        HeaderMap::new(),
        super::super::network::RemoteAddress(None),
        Json(CreateSession {
            processed_upgrade: None,
            playback_id: "control-player".into(),
            intent: Some(envelope(1, DesiredQuality::Original)),
            copy: Some(true),
            ..bare_create()
        }),
    )
    .await;
    assert!(
        control.is_ok(),
        "an unraced create must be accepted, or the refusal below proves \
             nothing: {:?}",
        control.err()
    );

    let pause = super::pause_create_after_ask_recorded(&state);

    let creating = {
        let state = state.clone();
        let user = user.clone();
        tokio::spawn(async move {
            create(
                crate::http::extract::AuthUser(user),
                State(state),
                AxPath(file_id),
                HeaderMap::new(),
                super::super::network::RemoteAddress(None),
                Json(CreateSession {
                    processed_upgrade: None,
                    playback_id: playback.into(),
                    intent: Some(envelope(1, DesiredQuality::Original)),
                    copy: Some(true),
                    ..bare_create()
                }),
            )
            .await
            .is_ok()
        })
    };

    let held = pause.reached().await;

    // The viewer changes their mind while it is frozen.
    let moved = state
        .store
        .record_desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            playback,
            &"9".repeat(64),
            "v1;quality=manual:720",
            9_000,
        )
        .await
        .expect("the viewer's new ask");
    assert_eq!(
        moved.revision, 2,
        "the ask moved while the create was frozen"
    );

    held.release();
    let completed = tokio::time::timeout(Duration::from_secs(120), creating)
        .await
        .expect("the create must finish once released")
        .expect("create task");

    assert!(
        !completed,
        "a create whose ask moved underneath it must not be answered as accepted"
    );
    assert!(
        state
            .store
            .media_session_route_for_playback(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
                playback
            )
            .await
            .expect("route")
            .is_none(),
        "and it must leave the playback pointing nowhere"
    );
}

#[tokio::test]
async fn an_ask_on_create_is_recorded_before_the_create_is_answered() {
    use plurx_core::playback::DesiredQuality;
    let state = resolver_state();
    let ask = envelope(1, DesiredQuality::Original);

    let answer = create_with(
        &state,
        CreateSession {
            processed_upgrade: None,
            playback_id: "player-a".into(),
            intent: Some(ask.clone()),
            ..bare_create()
        },
    )
    .await;
    assert!(
        answer.is_err(),
        "this create names a file that does not exist and cannot succeed"
    );

    let recorded = state
        .store
        .desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            "player-a",
        )
        .await
        .expect("reading the desired row");
    let recorded = recorded.expect("the ask is recorded even though the create failed");
    assert_eq!(
        recorded.digest,
        ask.digest(),
        "and it is the ask the viewer actually made"
    );
    assert_eq!(
        recorded.canonical_form,
        ask.selection.canonical_form(),
        "stored beside its digest so an operator can read it back"
    );
}

/// D3c: the ask rides in the claim, so a create refused before its claim
/// records none (D3 contract §4.5, §12-6), where it used to record the ask on
/// its way to the refusal. The refusal here is the HEVC copy-transport one,
/// which stands before the claim.
#[tokio::test]
async fn a_create_refused_before_its_claim_records_no_ask() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::playback::DesiredQuality;
    let state = resolver_state();
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Refused before claim".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "HEVC copy ingress".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let user = state
        .store
        .create_user("no-ask-before-claim", "hash", false)
        .await
        .expect("user");
    let file_id = state
        .store
        .upsert_file(
            item,
            "/media/refused-hvcc.mp4",
            1_023,
            1,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mp4".into()),
                video_codec: Some("hevc".into()),
                video_codec_tag: Some("hvc1".into()),
                field_order: None,
                video_profile: Some("Main".into()),
                width: Some(1920),
                height: Some(1080),
                bit_depth: Some(8),
                raw_json: Some(
                    r#"{"streams":[{"codec_type":"video","codec_name":"hevc","codec_tag_string":"hvc1","extradata_size":23}]}"#
                        .to_owned(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let ask = envelope(1, DesiredQuality::Original);
    let caps = caps_v2(
        r#"{"v":2,
                "video":[{"codec":"hevc","present":["sdr"],"max_height":2160}],
                "audio":["aac"],"containers":["mp4"],
                "transports":["progressive"],
                "progressive_hevc_sample_entries":["hvc1"],
                "display":{"hdr":false,"dolby_vision":false}}"#,
    );
    let playback = "no-ask-before-claim-player";
    let error = match create(
        crate::http::extract::AuthUser(user.clone()),
        State(state.clone()),
        AxPath(file_id),
        HeaderMap::new(),
        super::super::network::RemoteAddress(None),
        Json(CreateSession {
            processed_upgrade: None,
            playback_id: playback.into(),
            request_id: Some("no-ask-before-claim".into()),
            copy: Some(true),
            caps: Some(caps),
            intent: Some(ask),
            ..bare_create()
        }),
    )
    .await
    {
        Ok(_) => panic!("a client that omitted HLS cannot execute copy-HLS"),
        Err(error) => error,
    };
    assert!(
        matches!(
            error,
            ApiError::Typed {
                code: "unsupported_hevc_delivery",
                ..
            }
        ),
        "{error:?}"
    );
    let recorded = state
        .store
        .desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            playback,
        )
        .await
        .expect("reading the desired row");
    assert!(
        recorded.is_none(),
        "a create refused before its claim records no ask: {recorded:?}"
    );
}

/// D3c: a claim the user's allowance refuses is not a viewer who asked: the
/// ask rides in the claim, so an overloaded create records none.
#[tokio::test]
async fn an_overloaded_create_records_no_ask() {
    use plurx_core::playback::DesiredQuality;
    let state = resolver_state();
    let now = unix_ms();
    for n in 0..32 {
        let claimed = state
            .store
            .claim_media_session_request(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
                &format!("fill-{n}"),
                &"c".repeat(64),
                &format!("fill-playback-{n}"),
                &uuid::Uuid::new_v4().to_string(),
                now,
                now + 60_000,
            )
            .await
            .expect("fill the in-flight allowance");
        assert!(matches!(
            claimed,
            plurx_core::domain::MediaSessionRequestClaim::Acquired { .. }
        ));
    }
    let answer = create_with(
        &state,
        CreateSession {
            processed_upgrade: None,
            playback_id: "overloaded-player".into(),
            intent: Some(envelope(1, DesiredQuality::Original)),
            ..bare_create()
        },
    )
    .await;
    assert!(
        matches!(
            answer,
            Err(ApiError::TypedRetry {
                code: "media_session_overloaded",
                ..
            })
        ),
        "the claim is refused: {:?}",
        answer.as_ref().err()
    );
    let recorded = state
        .store
        .desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            "overloaded-player",
        )
        .await
        .expect("reading the desired row");
    assert!(
        recorded.is_none(),
        "an overloaded claim records no ask: {recorded:?}"
    );
}

/// D3 review B1/S3: a peer that is ahead answers `StaleSource` for the plan
/// this node's view gave the create. The local catalog, built from that same
/// plan, is complete and holds candidates, so only the refutation itself can
/// stop the create from picking one and building at the superseded revision:
/// the attempt ends before any pick, the view closes, and the create plans
/// once more from Authority. Driven through the real `create`, with the peer's
/// answer queued in place of the transport's.
#[tokio::test]
async fn a_peers_stale_answer_ends_a_view_plan_before_any_candidate_is_picked() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let state = resolver_state();
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Stale peer".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Stale peer".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let user = state
        .store
        .create_user("stale-peer", "hash", false)
        .await
        .expect("user");
    let file_id = state
        .store
        .upsert_file(item, "/media/stale-peer.mkv", 4096, 1, &ProbeResult {
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(8),
            raw_json: Some(serde_json::json!({"streams":[{"index":0,"codec_type":"video","codec_name":"h264","profile":"High","width":1920,"height":1080,"pix_fmt":"yuv420p","sample_aspect_ratio":"1:1","r_frame_rate":"24/1","avg_frame_rate":"24/1"}]}).to_string()),
            ..Default::default()
        })
        .await
        .expect("file");
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160}],"audio":["aac"],"containers":["mkv","mp4"],"transports":["hls"],"display":{"presentation_target":{"width_px":2436,"height_px":1125,"revision":1}}}"#,
    );
    // The first fan-out: a peer whose view and Authority hold another
    // revision. The second (the re-planned attempt): nothing more to say.
    state.media_pool.inject_peer_answers_for_test(vec![
        crate::media_pool::QualityCatalogResult::unavailable(
            crate::media_pool::CatalogCause::StaleSource,
        ),
    ]);
    state.media_pool.inject_peer_answers_for_test(Vec::new());
    let replans = crate::http::hls::start_plan::stale_replans();
    let _ = create(
        crate::http::extract::AuthUser(user.clone()),
        State(state.clone()),
        AxPath(file_id),
        HeaderMap::new(),
        super::super::network::RemoteAddress(None),
        Json(CreateSession {
            processed_upgrade: None,
            playback_id: "stale-peer-player".into(),
            request_id: Some("stale-peer-request".into()),
            quality_auto: Some(true),
            copy: Some(false),
            caps: Some(caps),
            ..bare_create()
        }),
    )
    .await;
    assert_eq!(
        crate::http::hls::start_plan::stale_replans(),
        replans + 1,
        "the peer's refutation re-planned the create once"
    );
    assert_eq!(
        state.media_pool.injected_peer_answers_left_for_test(),
        0,
        "both attempts ran their catalog fan-out"
    );
    assert!(
        state
            .applied
            .floor_noted(plurx_core::store::AppliedTable::Settings),
        "the view was closed"
    );
}

/// The control protocol being off must not make the ask disappear.
///
/// This is the configuration the handoff singles out. With the setting off
/// a session gets no control bootstrap and therefore no control channel, so
/// every rule that lives on the control path stops running. `resolver_state`
/// has never written the setting, so it is off here in exactly the way it is
/// off in production by default — and the row still lands, because the write
/// is on create and reads nothing about control.
/// The revision a create records reaches the pointer it eventually writes.
///
/// Three things have to line up for the fence to mean anything: a create
/// records the ask, an activation compares a revision, and a pointer stores
/// one. Each was proved alone, and nothing ran all three against a real
/// source — so an activation handed a re-read, or a pointer filled from
/// anywhere but the ask table, would look correct from either end.
#[tokio::test]
async fn a_created_playback_points_at_the_ask_its_create_recorded() {
    use plurx_core::playback::DesiredQuality;
    let (state, user, file_id) = servable_state().await;
    let ask = envelope(1, DesiredQuality::Original);

    let accepted = create(
        crate::http::extract::AuthUser(user.clone()),
        State(state.clone()),
        AxPath(file_id),
        HeaderMap::new(),
        super::super::network::RemoteAddress(None),
        Json(CreateSession {
            processed_upgrade: None,
            playback_id: "chain-player".into(),
            intent: Some(ask.clone()),
            copy: Some(true),
            ..bare_create()
        }),
    )
    .await
    .expect("the create must be accepted");
    assert!(
        !accepted.session_id().is_empty(),
        "a create answers with a session"
    );

    let recorded = state
        .store
        .desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            "chain-player",
        )
        .await
        .expect("reading the ask")
        .expect("the create recorded its viewer's ask");
    assert_eq!(recorded.digest, ask.digest());

    // The pointer's own revision is what the fence reads. A pointer written
    // for a playback with an ask must carry that ask's revision, or the
    // next legitimate write is refused as though it came from an old
    // binary — the guard turned against the thing it protects.
    let carried = state
        .store
        .validation_playback_pointer_desired_revision(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            "chain-player",
        )
        .await
        .expect("reading the pointer revision");
    assert_eq!(
        carried,
        Some(recorded.revision),
        "the pointer carries the ask that was current when it was written"
    );
}

/// How long one overlapping create may keep answering "not yet" before the
/// test calls it a hang. Not a latency claim: on a loaded runner the ownership
/// transition the other create holds can take tens of seconds.
const OVERLAPPING_CREATE_TEST_HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);
/// The player's create-retry ladder (`CREATE_RETRY.backoff_ms` in
/// `web/playback-policy.js`): three retries, then the owner is exhausted.
const OVERLAPPING_CREATE_TEST_RETRY_LADDER: [std::time::Duration; 3] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
];

/// Two creates for one playback, with the control protocol off.
///
/// The configuration §1 singles out, and the one where nothing else can
/// help: with control off there is no channel, no `ControlState`, and no
/// exchange — the create body is the entire record of what the viewer
/// wants. Two of them for the same playback is the shape a viewer produces
/// by changing their selection while the first is still starting.
///
/// Exactly one may end up owning the pointer, and the pointer must name the
/// ask that owner was built for. "Either could win" is the correct
/// expectation and "both did" is the bug: two pointers cannot exist, but a
/// pointer advanced by the loser after the winner landed is a viewer
/// watching the selection they abandoned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_creates_with_control_off_settle_on_one_ask() {
    use plurx_core::playback::DesiredQuality;
    let (state, user, file_id) = servable_state().await;
    state
        .store
        .put_setting(plurx_core::store::keys::PLAYBACK_CONTROL_PROTOCOL_V1, "0")
        .await
        .expect("turning the default-on control protocol off");
    assert_eq!(
        state
            .store
            .get_setting(plurx_core::store::keys::PLAYBACK_CONTROL_PROTOCOL_V1)
            .await
            .expect("reading the control setting"),
        Some("0".to_owned()),
        "the control protocol is off, which is the case under test"
    );
    let playback = "overlapping-player";

    let spawn_create = |quality| {
        let state = state.clone();
        let user = user.clone();
        // A 503 carrying a start "not yet" code (here `media_owner_transition`
        // while the other create holds the ownership transition on a loaded
        // runner) is the client contract's `create_503_not_yet`: the player
        // re-posts the same ask on its 1/2/4 s ladder and stops after the
        // third retry. The test does exactly that, under a hang guard, and
        // then asserts on what the two asks settled on. Any other answer,
        // including a typed retry with another code, is returned at once.
        tokio::spawn(async move {
            tokio::time::timeout(OVERLAPPING_CREATE_TEST_HANG_GUARD, async {
                let mut ladder = OVERLAPPING_CREATE_TEST_RETRY_LADDER.iter();
                loop {
                    let answer = create(
                        crate::http::extract::AuthUser(user.clone()),
                        State(state.clone()),
                        AxPath(file_id),
                        HeaderMap::new(),
                        super::super::network::RemoteAddress(None),
                        Json(CreateSession {
                            processed_upgrade: None,
                            playback_id: playback.into(),
                            intent: Some(envelope(1, quality)),
                            copy: Some(true),
                            ..bare_create()
                        }),
                    )
                    .await;
                    match (answer, ladder.next()) {
                        (
                            Err(ApiError::TypedRetry {
                                status: StatusCode::SERVICE_UNAVAILABLE,
                                code,
                                ..
                            }),
                            Some(delay),
                        ) if crate::playstart::START_NOT_YET_CODES.contains(&code) => {
                            tokio::time::sleep(*delay).await
                        }
                        (settled, _) => break settled,
                    }
                }
            })
            .await
            .expect("a create settles: answered or refused, not retried for a minute")
        })
    };
    let first = spawn_create(DesiredQuality::Original);
    let second = spawn_create(DesiredQuality::Manual { height: 720 });
    let (first, second) = tokio::join!(first, second);
    let first = first.expect("first task");
    let second = second.expect("second task");
    let accepted = [first.is_ok(), second.is_ok()]
        .into_iter()
        .filter(|accepted| *accepted)
        .count();
    assert!(
            accepted >= 1,
            "with control off, a viewer who asks twice must still get a session: first={:?}, second={:?}",
            first.as_ref().err(),
            second.as_ref().err(),
        );

    // Whatever the pointer ended up naming, it names the ask that is
    // recorded for the playback. A pointer carrying anything else is a
    // session serving a selection nothing says the viewer wants.
    let recorded = state
        .store
        .desired_selection(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            playback,
        )
        .await
        .expect("reading the ask")
        .expect("two creates recorded an ask between them");
    let carried = state
        .store
        .validation_playback_pointer_desired_revision(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            playback,
        )
        .await
        .expect("reading the pointer revision");
    if let Some(carried) = carried {
        assert_eq!(
            carried, recorded.revision,
            "the pointer names the ask the store has recorded, not an \
                 earlier one a loser advanced it to"
        );
    }
}

#[tokio::test]
async fn a_malformed_ask_refuses_the_create_and_records_nothing() {
    use plurx_core::playback::DesiredQuality;
    let state = resolver_state();
    let mut broken = envelope(
        1,
        DesiredQuality::Auto {
            height: None,
            candidate_id: None,
        },
    );
    broken.recipe_revision = 0;

    let answer = create_with(
        &state,
        CreateSession {
            processed_upgrade: None,
            playback_id: "player-bad".into(),
            intent: Some(broken),
            ..bare_create()
        },
    )
    .await;
    match answer {
        Err(ApiError::BadRequest(message)) => assert!(
            message.contains("recipe"),
            "the refusal names the axis that is wrong, got {message}"
        ),
        Err(other) => panic!("a zero revision must be a 400, got {other:?}"),
        Ok(_) => panic!("a zero revision must be refused, not answered"),
    }
    assert!(
        state
            .store
            .desired_selection(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
                "player-bad"
            )
            .await
            .expect("reading the desired row")
            .is_none(),
        "nothing may be recorded for an ask that was refused"
    );
}

/// A body with no envelope is the body every deployed client sends, and it
/// must behave exactly as it did before the field existed.
#[tokio::test]
async fn a_create_without_an_ask_records_nothing() {
    let state = resolver_state();
    let _ = create_with(
        &state,
        CreateSession {
            processed_upgrade: None,
            playback_id: "player-legacy".into(),
            ..bare_create()
        },
    )
    .await;
    assert!(
        state
            .store
            .desired_selection(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
                "player-legacy"
            )
            .await
            .expect("reading the desired row")
            .is_none(),
        "an older client asked for nothing new and owns no desired row"
    );
}

#[test]
fn a05_candidate_hls_isolation_requires_actual_auto_not_protocol_or_manual() {
    use plurx_core::playback::DesiredQuality;
    let mut body = bare_create();
    assert!(
        !body.candidate_auto_policy(),
        "old inferred Auto is not a candidate claim"
    );
    body.quality_auto = Some(true);
    assert!(body.candidate_auto_policy());
    body.copy = Some(true);
    assert!(
        !body.candidate_auto_policy(),
        "compat Original keeps legacy semantics"
    );
    body.intent = Some(envelope(
        1,
        DesiredQuality::Auto {
            height: None,
            candidate_id: None,
        },
    ));
    assert!(body.candidate_auto_policy(), "typed Auto is authoritative");
    body.intent = Some(envelope(1, DesiredQuality::Manual { height: 1080 }));
    assert!(
        !body.candidate_auto_policy(),
        "typed manual wins over compat Auto"
    );
    body.intent = Some(envelope(1, DesiredQuality::Original));
    assert!(!body.candidate_auto_policy());
    body.intent = Some(envelope(
        1,
        DesiredQuality::Auto {
            height: None,
            candidate_id: None,
        },
    ));
    body.height = Some(1440);
    assert!(
        !body.candidate_auto_policy(),
        "the explicit 1440 route is preserved"
    );
}

#[tokio::test]
async fn a05_candidate_auto_fallback_ignores_both_legacy_prior_branches() {
    let state = resolver_state();
    let mut source = hls_file(Vec::new());
    source.height = Some(2160);
    let prior = plurx_core::domain::NetworkPrior {
        credential_generation: Default::default(),
        client_class: "web".to_owned(),
        network_fingerprint: "candidate-isolation".to_owned(),
        sustained_kbps: Some(1),
        worst_rung_height: Some(2160),
        starved_at_ms: Some(unix_ms()),
        sample_count: 99,
        updated_at_ms: unix_ms(),
        link_worst_rung_height: None,
        link_starved_at_ms: None,
    };
    let neutral = resolve_height(&state, Some(&source), None, false, None, None).await;
    // A create hands in its snapshot's HWACCEL value instead of reading
    // it; an unset preference ("") must resolve exactly as the read does.
    assert_eq!(
        resolve_height(&state, Some(&source), None, false, None, Some("")).await,
        neutral
    );
    let isolated = resolve_height(
        &state,
        Some(&source),
        crate::http::stream::prior_for_candidate_policy(Some(&prior), true),
        false,
        None,
        None,
    )
    .await;
    let legacy = resolve_height(&state, Some(&source), Some(&prior), false, None, None).await;
    assert_eq!(isolated, neutral);
    assert!(
        legacy < isolated,
        "legacy policy still consumes its old rate/starvation history"
    );
    assert_eq!(
        resolve_height(&state, Some(&source), Some(&prior), false, Some(1440), None).await,
        1440
    );
    assert_eq!(
        resolve_height(&state, Some(&source), Some(&prior), false, Some(2160), None).await,
        2160
    );
}

/// D6 at create: with the displayed aspect unknown, `resolve_plan` skips
/// `select_quality_candidate` and falls back to "the Encode candidate at
/// `height`". That height is resolved without the measured-Link verdict,
/// so it can be the very rung the verdict removed — and an exact lookup
/// in the narrowed catalog then answered
/// `candidate_encode_route_unavailable`. The verdict narrows Auto; it
/// never refuses playback. This drives the fallback exactly as create
/// wires it: the catalog `link_starved_catalog` narrowed, and the one it
/// narrowed from.
#[test]
fn d6_unknown_aspect_fallback_lands_below_the_starved_rung_instead_of_refusing() {
    use plurx_core::domain::{NetworkPrior, NETWORK_PRIOR_STARVED_TTL_MS};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let row = |height: u32, route: CandidateRoute| {
        let digest = [(height / 8) as u8 ^ route as u8; 32];
        QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route,
            planned_codec: None,
            normalized_geometry: true,
            width: height * 16 / 9,
            height,
            target_height: height,
            average_bps: None,
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        }
    };
    let offered = vec![
        row(2160, CandidateRoute::Remux),
        row(1080, CandidateRoute::Encode),
        row(720, CandidateRoute::Encode),
        row(480, CandidateRoute::Encode),
    ];
    // A reopen for another audio output keeps the picture: the asked height and
    // grade, though the catalog lists SDR first and another height is proven.
    let mut hdr = row(720, CandidateRoute::Encode);
    hdr.grade = plurx_core::transcode::OutputGrade::Hdr10;
    let mut graded = offered.clone();
    graded.push(hdr);
    let reopen = |reason, copy, height| CreateSession {
        reopen_reason: reason,
        copy: Some(copy),
        height,
        ..bare_create()
    };
    let route = Some(crate::transcode::ReopenReason::Route);
    let kept = |body: CreateSession, hdr10| {
        route_reopen_encode_candidate(&graded, &body, hdr10)
            .map(|row| (row.target_height, row.grade))
    };
    use plurx_core::transcode::OutputGrade::{Hdr10, Sdr};
    assert_eq!(
        kept(reopen(route, false, Some(720)), true),
        Some((720, Hdr10))
    );
    assert_eq!(
        kept(reopen(route, false, Some(720)), false),
        Some((720, Sdr))
    );
    assert_eq!(kept(reopen(route, false, Some(900)), false), None);
    assert_eq!(kept(reopen(route, false, None), false), None);
    // The intent alone names the height, and outranks an older body height.
    for body_height in [None, Some(480)] {
        let mut named = reopen(route, false, body_height);
        named.intent = serde_json::from_value(serde_json::json!({
            "lifetime_id":"viewer","recipe_revision":1,"destination_revision":1,
            "transport_revision":1,"selection":{"quality":{"mode":"auto","height":720},
            "codec":"auto","dynamic_range":"auto","audio_track":null,"audio_offset_ms":0,
            "subtitles":{"mode":"off"}}}))
        .expect("intent");
        assert_eq!(kept(named, true), Some((720, Hdr10)));
    }
    assert_eq!(kept(reopen(route, true, Some(720)), false), None);
    assert_eq!(kept(reopen(None, false, Some(720)), false), None);
    let mut stale_processed = row(1080, CandidateRoute::Encode);
    stale_processed.processed_dv = true;
    stale_processed.planned_codec = Some("hevc".into());
    stale_processed.grade = plurx_core::transcode::OutputGrade::Hdr10;
    stale_processed.sustainable = false;
    let mut with_description = vec![stale_processed];
    with_description.extend(offered.clone());
    assert!(
        auto_encode_fallback(&with_description, None, 1080).is_some_and(|row| !row.processed_dv),
        "stale descriptive identity cannot become ordinary Auto fallback"
    );
    let now = 10 * NETWORK_PRIOR_STARVED_TTL_MS;
    let prior = NetworkPrior {
        link_worst_rung_height: Some(1080),
        link_starved_at_ms: Some(now - 1_000),
        ..Default::default()
    };
    let narrowed =
        crate::http::hls::link_receipts::link_starved_catalog(Some(&prior), offered.clone(), now);
    assert!(
        narrowed.len() < offered.len(),
        "fixture: the verdict must narrow the catalog"
    );
    // The starved rung is gone, so the narrowed catalog alone already
    // answers below it.
    assert_eq!(
        auto_encode_fallback(&narrowed, None, 1080).map(|picked| picked.target_height),
        Some(720),
        "the narrowed catalog answers below the starved rung"
    );
    for height in [1080, 2160] {
        let picked = auto_encode_fallback(&narrowed, Some(offered.as_slice()), i64::from(height))
            .expect("a narrowed Auto still plays");
        assert_eq!(
                (picked.target_height, picked.route),
                (720, CandidateRoute::Encode),
                "height {height} at or above the starved rung lands on the highest Encode rung below it"
            );
    }
    assert_eq!(
        auto_encode_fallback(&narrowed, Some(offered.as_slice()), 480)
            .map(|picked| picked.target_height),
        Some(480),
        "a height the verdict left in place is taken as is"
    );
    // A catalog the verdict did not narrow takes the same at-or-below
    // lookup: an exact rung wins, and a height the catalog never offered
    // lands on the highest offered rung below it, never a new one.
    assert_eq!(
        auto_encode_fallback(&offered, None, 1080).map(|picked| picked.target_height),
        Some(1080)
    );
    assert_eq!(
        auto_encode_fallback(&offered, None, 900).map(|picked| picked.target_height),
        Some(720)
    );
    // Nothing at or below `height` in the narrowed catalog: the
    // un-narrowed one answers rather than a refusal.
    let only_high = vec![row(720, CandidateRoute::Encode)];
    let before = vec![
        row(1080, CandidateRoute::Encode),
        row(360, CandidateRoute::Encode),
    ];
    assert_eq!(
        auto_encode_fallback(&only_high, Some(before.as_slice()), 480)
            .map(|picked| picked.target_height),
        Some(360)
    );
}

#[test]
fn processed_requalification_replaces_hint_once_and_refuses_full_recipe_collision() {
    use plurx_core::playback::candidate::CandidateId;
    let mut candidate = crate::transcode::continuous_test_candidate_context(
        CandidateId::for_recipe_digest([7; 32]),
        [7; 32],
        720,
    )
    .selected_candidate;
    candidate.processed_dv = true;
    candidate.planned_codec = Some("hevc".into());
    candidate.grade = plurx_core::transcode::OutputGrade::Hdr10;
    candidate.sustainable = false;
    let mut hint = crate::media_pool::WorkerQualityCandidate {
        node_id: "node-a".into(),
        candidate,
        binding: Some(crate::media_pool::PlanningBinding {
            generation: 1,
            source_digest: "a".repeat(64),
        }),
        partial: false,
        dispatch_supported: true,
    };
    let mut catalog = crate::media_pool::QualityCatalogResult {
        candidates: vec![hint.clone(), hint.clone()],
        complete: false,
        causes: vec![crate::media_pool::CatalogCause::LocalDeadline],
        authority_refused: false,
        local_measurements: None,
    };
    let mut partial_ordinary = hint.clone();
    partial_ordinary.candidate = crate::transcode::continuous_test_candidate_context(
        CandidateId::for_recipe_digest([9; 32]),
        [9; 32],
        720,
    )
    .selected_candidate;
    partial_ordinary.partial = true;
    let mixed = vec![hint.clone(), partial_ordinary.clone()];
    let initial = eligible_quality_workers(&mixed, true, "node-a");
    assert!(
        initial
            .iter()
            .any(|row| row.candidate.id == partial_ordinary.candidate.id),
        "stale complete description cannot suppress local partial ordinary Auto fallback"
    );
    assert!(auto_encode_fallback(
        &initial
            .iter()
            .map(|row| row.candidate.clone())
            .collect::<Vec<_>>(),
        None,
        720
    )
    .is_some_and(|row| !row.processed_dv));
    for ceiling in [None, Some(720)] {
        let prepared = preparation_catalog_workers(&mixed, "node-a", true, ceiling);
        assert!(
            prepared
                .iter()
                .any(|row| row.candidate.id == partial_ordinary.candidate.id),
            "unplayable complete processed hints cannot suppress fitting ordinary preparation"
        );
        assert!(
            !preparation_catalog_workers(&mixed, "node-a", false, ceiling)
                .iter()
                .any(|row| row.candidate.id == partial_ordinary.candidate.id),
            "explicit preparation cannot borrow Auto's partial fallback"
        );
    }
    let explicit = eligible_quality_workers(&mixed, false, "node-a");
    assert_eq!(
        explicit.len(),
        1,
        "explicit known identity keeps independent completeness"
    );
    assert_eq!(explicit[0].candidate.id, hint.candidate.id);
    hint.candidate.sustainable = true;
    upsert_processed_worker_candidate(&mut catalog, hint.clone())
        .expect("admitted requalification");
    assert_eq!(
        catalog.candidates.len(),
        1,
        "one selected descriptor can bind recovery and link receipts"
    );
    assert!(catalog.candidates[0].candidate.playable());
    assert!(
        !catalog.complete,
        "independent descriptor does not complete ordinary discovery"
    );
    let mut collision = hint.clone();
    collision.candidate.recipe_digest = [8; 32];
    catalog.candidates.push(collision);
    assert!(upsert_processed_worker_candidate(&mut catalog, hint).is_err());
    assert_eq!(
        catalog.candidates.len(),
        2,
        "collision refusal leaves the prior catalog untouched"
    );
}

/// file62 on Cinema: two workers with the same encoder offered the same 2160p
/// HDR10 recipe, so the start response listed its ID twice and recovery's
/// incumbent bind, which needs exactly one row, refused the verified processed
/// upgrade as `candidate_mismatch`. The public list keeps one row per ID (with
/// equal evidence, the local worker's) and still lists each worker's distinct
/// recipes.
#[test]
fn a_recipe_two_workers_offer_is_listed_once_in_the_start_response() {
    use plurx_core::playback::candidate::CandidateId;
    let row = |node: &str, seed: u8, partial: bool| crate::media_pool::WorkerQualityCandidate {
        node_id: node.into(),
        candidate: crate::transcode::continuous_test_candidate_context(
            CandidateId::for_recipe_digest([seed; 32]),
            [seed; 32],
            720,
        )
        .selected_candidate,
        binding: None,
        partial,
        dispatch_supported: true,
    };
    let local = row("node-a", 7, false);
    let peer_twin = row("node-b", 7, false);
    let peer_own = row("node-b", 9, false);
    let peer_partial = row("node-b", 11, true);
    let catalog = crate::media_pool::QualityCatalogResult {
        candidates: vec![local.clone(), peer_twin, peer_own.clone(), peer_partial],
        complete: true,
        causes: Vec::new(),
        authority_refused: false,
        local_measurements: None,
    };
    let listed = public_quality_candidates(Some(&catalog), "node-a");
    assert_eq!(
        listed,
        vec![local.candidate.clone(), peer_own.candidate],
        "one row per ID, the local worker's on equal evidence; a peer's partial row stays out"
    );
    assert_eq!(
        listed
            .iter()
            .filter(|candidate| candidate.id == local.candidate.id)
            .count(),
        1,
        "recovery binds the incumbent's single row"
    );
    assert!(public_quality_candidates(None, "node-a").is_empty());
}

#[tokio::test]
async fn a05_geometry_promoted_compat_copy_carries_resolved_auto_policy() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    prepare_catalog_test_encoder().await;
    let state = resolver_state();
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "A05 geometry promotion".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "geometry promotion".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = state
        .store
        .upsert_file(
            item,
            "/media/a05-geometry.mkv",
            1000,
            1,
            &ProbeResult {
                video_codec: Some("h264".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(8),
                raw_json: Some(
                    serde_json::json!({"streams":[{
                        "index":0,"codec_type":"video","codec_name":"h264","profile":"High",
                        "width":3840,"height":2160,"pix_fmt":"yuv420p",
                        "sample_aspect_ratio":"1:1","r_frame_rate":"24/1","avg_frame_rate":"24/1"
                    }]})
                    .to_string(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let source = state
        .store
        .get_file(id)
        .await
        .expect("file read")
        .expect("source");
    let body = CreateSession {
        processed_upgrade: None,
        playback_id: "geometry-auto".into(),
        copy: Some(true),
        quality_auto: Some(true),
        caps: Some(
            serde_json::from_value(serde_json::json!({"v":2,"video":[{
                "codec":"h264","max_width":1920,"max_height":1080,"present":["sdr"]
            }]}))
            .expect("bounded decoder caps"),
        ),
        ..bare_create()
    };
    assert!(
        !body.candidate_auto_policy(),
        "the original wire copy was not candidate Auto"
    );
    let resolved = resolve_plan(
        PlanInputs {
            snapshot: None,
            state: &state,
            user_id: 7,
            file_id: id,
            source: Some(&source),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        None,
        body,
    )
    .await
    .expect("geometry-promoted plan");
    assert!(matches!(
        resolved.request.kind,
        crate::transcode::SessionKind::Transcode { .. }
    ));
    assert!(
        resolved.candidate_auto_policy,
        "response policy must follow actual normalized Auto"
    );
    assert_eq!(
        resolved.intent_fingerprint,
        resolved.request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 }
        ),
        "the private resolved policy field does not alter request identity"
    );
}

async fn resolved_height(state: &AppState, source: &MediaFile, asked: Option<i64>) -> i64 {
    let body = CreateSession {
        processed_upgrade: None,
        playback_id: "player-a".into(),
        height: asked,
        ..bare_create()
    };
    resolve_plan(
        PlanInputs {
            snapshot: None,
            state,
            user_id: 7,
            file_id: source.id,
            source: Some(source),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        None,
        body,
    )
    .await
    .expect("resolve")
    .height
}

/// The three arms of the height resolution — the largest thing
/// `resolve_plan` extracted that was not already a named function. (The
/// native-subtitle validation and the `request_id` length check are also
/// inline; both are covered through the real handler by
/// `hls_create_rejects_native_subtitle_indices_it_cannot_serve`.)
///
/// They are policy, not arithmetic, and each is a different promise:
///
/// * **the source's own height is never snapped and never downgraded** —
///   it is the Original/forced-burn promise the player reads as
///   `sessionHeight`;
/// * **an explicit rung from a menu snaps onto the ladder**, so a stray
///   number lands somewhere the encoder has rungs for;
/// * **an above-ladder height passes through as what it is**, rather than
///   being pulled down to the nearest rung.
///
/// Splitting the match is how one of the three gets lost, so this test
/// exists to make that loud.
#[tokio::test]
async fn the_height_resolution_keeps_its_three_promises() {
    let state = resolver_state();
    let mut odd_source = hls_file(Vec::new());
    odd_source.height = Some(900);

    assert_eq!(
        resolved_height(&state, &odd_source, Some(900)).await,
        900,
        "the source's own height is a promise, and is neither snapped nor \
             downgraded",
    );
    assert_eq!(
        resolved_height(&state, &odd_source, Some(1079)).await,
        crate::transcode::snap_height(1079),
        "a stray rung from a menu snaps onto the ladder",
    );
    let above = crate::transcode::MAX_HEIGHT;
    assert_eq!(
        resolved_height(&state, &odd_source, Some(above)).await,
        above,
        "an above-ladder height passes through as what it is",
    );
    // A below-ladder ask lands on the ladder's lowest rung. The new 144p
    // rung meets `MIN_HEIGHT`, so snapping and clamping agree at the floor.
    let floor = resolved_height(&state, &odd_source, Some(1)).await;
    assert_eq!(floor, crate::transcode::snap_height(1));
    assert_eq!(floor, crate::transcode::MIN_HEIGHT);
    // Upward it does bind, and it is the only thing that does: an
    // above-ladder height passes the snap through untouched, so without
    // the clamp a body asking for 100000 builds a transcode at 100000.
    assert_eq!(
        resolved_height(&state, &odd_source, Some(crate::transcode::MAX_HEIGHT + 1)).await,
        crate::transcode::MAX_HEIGHT,
    );
}

/// Auto is the arm every client that does not pin a quality takes, and the
/// only one that reads the stored network prior or the HDR10 ask. Both
/// reach `auto_height_for_request` or neither does — and a resolver that
/// dropped either would still return a plausible height, which is why this
/// compares against the same call rather than against a constant.
#[tokio::test]
async fn auto_asks_the_ladder_with_everything_it_was_given() {
    let state = resolver_state();
    let mut source = hls_file(Vec::new());
    source.height = Some(2160);
    let prior = plurx_core::domain::NetworkPrior {
        credential_generation: Default::default(),
        client_class: "web".to_owned(),
        network_fingerprint: "fingerprint".to_owned(),
        // A measured slow link, which is the whole reason Auto reads the
        // prior at all.
        sustained_kbps: Some(4_000),
        worst_rung_height: Some(1080),
        starved_at_ms: Some(1),
        sample_count: 12,
        updated_at_ms: 1,
        link_worst_rung_height: None,
        link_starved_at_ms: None,
    };

    for hdr10 in [false, true] {
        let body = CreateSession {
            processed_upgrade: None,
            playback_id: "player-a".into(),
            height: None,
            hdr10: Some(hdr10),
            ..bare_create()
        };
        let resolved = resolve_plan(
            PlanInputs {
                snapshot: None,
                state: &state,
                user_id: 7,
                file_id: source.id,
                source: Some(&source),
                network_prior: Some(&prior),
                network_identity: None,
                incumbent_receipt: None,
            },
            None,
            body,
        )
        .await
        .expect("resolve auto")
        .height;
        let expected = state
            .transcode
            .auto_height_for_request(Some(&source), Some(&prior), hdr10)
            .await
            .clamp(crate::transcode::MIN_HEIGHT, crate::transcode::MAX_HEIGHT);
        assert_eq!(
            resolved, expected,
            "auto must carry the source, the prior and hdr10={hdr10}",
        );
    }
}

/// A Library channel recomputes where its programme is now on every post.
/// The web create-retry ladder re-posts a "still building" 503 under the same
/// `request_id`, so that position must not enter the claim's fingerprint: a
/// retry seconds later is the same intent and has to join the start under
/// way, not be refused with "request_id was already used for a different
/// session intent". The server's position must still be the one the session
/// is built at, and a different tune is still a different intent.
#[tokio::test]
async fn a_library_channel_retry_keeps_its_fingerprint_while_the_server_start_moves() {
    use super::create::{resolve_plan_with_scope, ServiceCreatePurpose};
    let state = resolver_state();
    let source = dolby_vision_p8_file();
    // What the client posts: its own idea of the position, which may differ
    // between attempts, and is not what the session is built at.
    let client = |start| CreateSession {
        playback_id: "player-a".into(),
        request_id: Some("tune-retry".into()),
        start: Some(start),
        ..bare_create()
    };
    let inputs = || PlanInputs {
        snapshot: None,
        state: &state,
        user_id: 7,
        file_id: source.id,
        source: Some(&source),
        network_prior: None,
        network_identity: None,
        incumbent_receipt: None,
    };
    let tune = |tune_sequence, start_seconds| ServiceCreatePurpose::LibraryChannel {
        purpose: crate::http::library_channels::LibraryChannelPlaybackPurpose {
            channel_id: "channel-a".into(),
            generation_id: "generation-a".into(),
            cycle: 3,
            ordinal: 4,
            tune_sequence,
            starts_at_ms: 1_000_000,
            ends_at_ms: 4_600_000,
        },
        start_seconds,
    };
    // Through the route's own body builder, so a route that wrote the server
    // position (or kept the client's) into the body fails here.
    let resolve = |client_start: f64, tune_sequence: u64, position_ms: i64| {
        let (body, start_seconds) =
            crate::http::library_channels::channel_create_body(client(client_start), position_ms);
        let purpose = tune(tune_sequence, start_seconds);
        let inputs = inputs();
        async move {
            let mut resolved = resolve_plan_with_scope(inputs, None, body, purpose.plan_scope())
                .await
                .expect("resolve the channel create");
            let fingerprint = purpose
                .bind_policy(&mut resolved.request, resolved.intent_fingerprint.clone())
                .expect("bind the channel purpose");
            (fingerprint, resolved.request.start_seconds)
        }
    };

    let (first, first_start) = resolve(600.0, 9, 600_125).await;
    let (retry, retry_start) = resolve(603.5, 9, 604_871).await;
    assert_eq!(
        first, retry,
        "a retry of the same tune under one request_id must fingerprint \
         identically even though the server's position (and the client's \
         echo of it) moved, or it is refused with a 409 instead of joining \
         its own start",
    );
    assert_eq!(first_start, 600.125, "the server's position is applied");
    assert_eq!(retry_start, 604.871, "not the client's echo of it");

    let (other_tune, _) = resolve(600.0, 10, 600_125).await;
    assert_ne!(
        first, other_tune,
        "a different tune is a different intent and must still conflict",
    );
}

/// The fingerprint is taken from the intent as sent, before the review is
/// applied — so a retry of the same body recovers the same session even on
/// a node whose review would decide differently.
#[tokio::test]
async fn the_intent_fingerprint_ignores_the_review() {
    let state = resolver_state();
    let source = dolby_vision_p8_file();
    // Built twice rather than cloned: `CreateSession` is a wire type and
    // deriving `Clone` on it for a test would be the test changing the
    // contract to suit itself.
    let body = || CreateSession {
        processed_upgrade: None,
        playback_id: "player-a".into(),
        copy: Some(true),
        preserve_dolby_vision: Some(false),
        hdr10: Some(false),
        ..bare_create()
    };
    let inputs = || PlanInputs {
        snapshot: None,
        state: &state,
        user_id: 7,
        file_id: source.id,
        source: Some(&source),
        network_prior: None,
        network_identity: None,
        incumbent_receipt: None,
    };
    let plain = resolve_plan(inputs(), None, body())
        .await
        .expect("resolve without a review");
    let review = review_client_plan(
        &dolby_vision_client(),
        None,
        &source,
        &capable_node(),
        true,
        true,
        NOW_MS,
    );
    let reviewed = resolve_plan(inputs(), Some(review), body())
        .await
        .expect("resolve with a review");

    assert_eq!(
        plain.intent_fingerprint, reviewed.intent_fingerprint,
        "the review must not move the fingerprint, or a transport retry \
             on a differently-deciding binary gets a 409 instead of its own \
             session",
    );
    assert_ne!(
        plain.request.kind, reviewed.request.kind,
        "and the review must still reach the request",
    );
    assert_eq!(
        plain.plan_notes,
        Vec::<String>::new(),
        "no review, nothing to note",
    );
}

/// A review's notes reach the resolved plan. They are what the create
/// response shows a client about a plan it did not get, so dropping them
/// on the floor between `apply_plan_review` and `ResolvedPlan` would be
/// silent.
#[tokio::test]
async fn a_reviews_notes_reach_the_resolved_plan() {
    let state = resolver_state();
    let source = dolby_vision_p8_file();
    // A body that claims more than its own caps support: the review
    // overrides it and says so. Same fixture as
    // `a_create_that_claims_more_than_its_caps_gets_the_servers_plan_and_a_note`,
    // because a note is what that case exists to produce.
    let review = review_client_plan(
        &no_dolby_vision_client(),
        None,
        &source,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(!review.notes.is_empty(), "fixture must produce notes");
    let expected = review.notes.clone();
    let resolved = resolve_plan(
        PlanInputs {
            snapshot: None,
            state: &state,
            user_id: 7,
            file_id: source.id,
            source: Some(&source),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        Some(review),
        CreateSession {
            processed_upgrade: None,
            playback_id: "player-a".into(),
            copy: Some(true),
            preserve_dolby_vision: Some(true),
            ..bare_create()
        },
    )
    .await
    .expect("resolve with notes");
    assert_eq!(resolved.plan_notes, expected);
}

/// The server's re-derivation reaches the session, and the body never
/// does.
///
/// `review_client_plan` is well covered; this is the wire between it and
/// the request that gets built, and each field it carries fails
/// differently if the wire is cut. `preserve_dolby_vision` reverts to the
/// client's own echo — the pre-caps-v2 bug where a blanket `dv=1` got
/// Safari a preserved Profile 7 it could not decode. `hdr10` reverts to a
/// claim the caps did not support. And `convert_dolby_vision` is never set
/// at all: `into_request` leaves it false because a client has no way to
/// ask for a conversion, so this assignment is the *only* one, and without
/// it the whole milestone is dead code that ships and does nothing.
#[test]
fn the_reconciled_plan_reaches_the_request_and_the_body_cannot() {
    let body = CreateSession {
        processed_upgrade: None,
        playback_id: "p".into(),
        copy: Some(true),
        // The client asks for the opposite of everything the review says.
        preserve_dolby_vision: Some(false),
        hdr10: Some(false),
        ..bare_create()
    };
    let mut request = body.into_request(1, 0);
    let asked = request.kind;
    assert!(
        matches!(
            asked,
            crate::transcode::SessionKind::Copy {
                convert_dolby_vision: false,
                ..
            }
        ),
        "a client cannot ask to be handed a conversion: {asked:?}"
    );

    // …including a client that asks for everything adjacent to one. The
    // conversion is not a wire field, so no combination of body values can
    // produce it — which is what makes the assignment below the only one.
    let eager = CreateSession {
        processed_upgrade: None,
        playback_id: "p".into(),
        copy: Some(true),
        preserve_dolby_vision: Some(true),
        hdr10: Some(true),
        ..bare_create()
    }
    .into_request(1, 0);
    assert!(
        matches!(
            eager.kind,
            crate::transcode::SessionKind::Copy {
                convert_dolby_vision: false,
                preserve_dolby_vision: true,
                ..
            }
        ),
        "asking to preserve is not asking to convert: {:?}",
        eager.kind
    );

    let notes = apply_plan_review(
        &mut request,
        PlanReview {
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            dual_layer_as_copied: false,
            hdr10: true,
            notes: vec!["a note".to_owned()],
            mismatched: false,
        },
    );
    let crate::transcode::SessionKind::Copy {
        preserve_dolby_vision,
        convert_dolby_vision,
        ..
    } = request.kind
    else {
        panic!("a copy request stays a copy request");
    };
    assert!(preserve_dolby_vision, "the server's answer, not the body's");
    assert!(
        convert_dolby_vision,
        "the only assignment there is — without it the conversion never runs"
    );
    assert!(request.hdr10, "and the same for the HDR10 request");
    assert_eq!(notes, vec!["a note".to_owned()]);

    // A transcode request has no Dolby Vision fields to carry, and must
    // still take the notes and the HDR10 answer.
    let mut transcode = CreateSession {
        processed_upgrade: None,
        playback_id: "p".into(),
        height: Some(1080),
        ..bare_create()
    }
    .into_request(1, 1080);
    apply_plan_review(
        &mut transcode,
        PlanReview {
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            dual_layer_as_copied: false,
            hdr10: true,
            notes: Vec::new(),
            mismatched: false,
        },
    );
    assert!(matches!(
        transcode.kind,
        crate::transcode::SessionKind::Transcode { .. }
    ));
    assert!(transcode.hdr10);
}

/// A Profile 7 title reaches a Profile-8 client as a conversion, and the
/// conversion follows the preservation wherever that goes.
///
/// The two flags are set together and clamped together. `convert` is not a
/// wire field — a client has no way to be right or wrong about it — so it
/// is never compared against anything the body asked for; it follows
/// `preserve_dolby_vision`, and the `compatible_hdr_base` retry is the
/// case that makes it matter. A client that decoded Dolby Vision, failed
/// on this title, and asked for the plain HDR10 base must not be handed a
/// *converted* Dolby Vision stream instead: that is the same stream it
/// just failed on, wearing a different profile number.
#[test]
fn a_declined_dolby_vision_plan_declines_the_converted_kind_too() {
    let mut file = dolby_vision_p8_file();
    file.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".into());
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.level = Some(6);
    file.dolby_vision.bl_compat_id = Some(1);

    // The ordinary answer for a client that takes 8 and not 7.
    let converted = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(converted.convert_dolby_vision);
    assert!(
        converted.preserve_dolby_vision,
        "there is nothing to convert in a stream the filter removed"
    );

    // The client declines Dolby Vision by not asking for it. The
    // conversion goes with it.
    let declined = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        false,
        false,
        NOW_MS,
    );
    assert!(!declined.preserve_dolby_vision);
    assert!(
        !declined.convert_dolby_vision,
        "a client that declined Dolby Vision declined the converted kind"
    );

    // And the same through the named override, which is the path Apple's
    // retry actually takes.
    let overridden = review_client_plan(
        &dolby_vision_client(),
        Some(&CreateOverrides {
            compatible_hdr_base: Some(true),
            ..Default::default()
        }),
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(!overridden.preserve_dolby_vision);
    assert!(!overridden.convert_dolby_vision);
}

/// plurx Player names Profile 7 and composes the enhancement layer itself, so
/// its plan hands a dual-layer source over as copied, and says so: a copy
/// narrows every dual-layer source it is not told about to the base layer.
#[test]
fn a_client_that_names_profile_7_is_handed_the_dual_layer_as_copied() {
    let mut file = dolby_vision_p8_file();
    file.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".into());
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.level = Some(6);
    file.dolby_vision.bl_compat_id = Some(1);
    let player = caps_v2(
        r#"{"v":2,
                "video":[{"codec":"hevc","present":["sdr","pq"],"dv_profiles":[5,7,8],
                          "max_height":2160}],
                "audio":["aac"],"containers":["mkv","mp4"],
                "dv_transport":"hls",
                "display":{"hdr":true,"dolby_vision":true}}"#,
    );
    let review = review_client_plan(&player, None, &file, &capable_node(), true, false, NOW_MS);
    assert!(review.preserve_dolby_vision);
    assert!(
        !review.convert_dolby_vision,
        "a client that decodes 7 is not converted"
    );
    assert!(review.dual_layer_as_copied);

    // A client that takes 8 and not 7 is converted, never handed the layers.
    let converted = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(converted.convert_dolby_vision);
    assert!(!converted.dual_layer_as_copied);

    // Declining Dolby Vision declines it too.
    let declined = review_client_plan(&player, None, &file, &capable_node(), false, false, NOW_MS);
    assert!(!declined.dual_layer_as_copied);

    // And a single-layer source has nothing to hand over.
    let single = review_client_plan(
        &player,
        None,
        &dolby_vision_p8_file(),
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(single.preserve_dolby_vision);
    assert!(!single.dual_layer_as_copied);

    // The review is what the copy reads, and no body can claim it.
    let body = CreateSession {
        processed_upgrade: None,
        playback_id: "p".into(),
        copy: Some(true),
        preserve_dolby_vision: Some(true),
        ..bare_create()
    };
    let mut request = body.into_request(1, 0);
    assert!(matches!(
        request.kind,
        crate::transcode::SessionKind::Copy {
            dual_layer_as_copied: false,
            ..
        }
    ));
    apply_plan_review(&mut request, review);
    assert!(matches!(
        request.kind,
        crate::transcode::SessionKind::Copy {
            dual_layer_as_copied: true,
            ..
        }
    ));
}

/// Apple's `forceCompatibleHDRBase` retry, and why it needs a name.
///
/// The client decoded the Dolby Vision stream, failed on this title, and
/// is asking for the HDR10-compatible base. Its caps are still correct —
/// the device really does take Profile 8 — so the re-derivation says
/// "preserve", and without a named override the create would hand it back
/// exactly the stream it just failed on, forever. The override lowers the
/// plan and leaves its own reason, and it is *not* counted as a mismatch:
/// nothing disagreed, the client asked for something legitimate.
#[test]
fn the_compatible_base_override_lowers_the_plan_without_being_a_mismatch() {
    let file = dolby_vision_p8_file();
    let review = review_client_plan(
        &dolby_vision_client(),
        Some(&CreateOverrides {
            compatible_hdr_base: Some(true),
            force: None,
            retain_output: None,
        }),
        &file,
        &capable_node(),
        false, // the retry's body echoes the lowered plan
        true,
        NOW_MS,
    );

    assert!(!review.preserve_dolby_vision);
    assert!(
        !review.mismatched,
        "a named override is an explanation, not a disagreement"
    );
    assert_eq!(
        review.notes,
        vec!["override compatible_hdr_base: Dolby Vision declined by the client".to_owned()]
    );
}

/// The same override on a title the plan was never going to send as
/// Dolby Vision.
///
/// Harmless — the plan is already what the client is asking for — but
/// worth a line, because a client retrying the compatible base on an
/// HDR10 title is a client chasing a failure that came from somewhere
/// else, and the next person debugging it should not have to guess that.
#[test]
fn the_compatible_base_override_says_so_when_it_had_nothing_to_decline() {
    let mut file = hls_file(Vec::new());
    file.hdr = Some("hdr10".into());
    file.hdr_format = Some("HDR10".into());
    let review = review_client_plan(
        &no_dolby_vision_client(),
        Some(&CreateOverrides {
            compatible_hdr_base: Some(true),
            force: None,
            retain_output: None,
        }),
        &file,
        &capable_node(),
        false,
        false,
        NOW_MS,
    );
    assert!(!review.preserve_dolby_vision);
    assert!(!review.mismatched);
    assert_eq!(
        review.notes,
        vec![
            "override compatible_hdr_base had nothing to decline: the plan was \
                 not Dolby Vision"
                .to_owned()
        ]
    );
}

/// The quality menu is fed *into* the derivation, not compared against
/// it.
///
/// A forced transcode is a viewer's answer to a different question — how
/// big should this stream be — and the plan it produces is still the
/// server's. It leaves a note anyway: a viewer who forced a transcode and
/// then read an SDR badge deserves those two facts next to each other
/// rather than a support thread.
#[test]
fn a_forced_rung_produces_the_servers_plan_for_that_force_and_says_which() {
    let file = dolby_vision_p8_file();
    let review = review_client_plan(
        &dolby_vision_client(),
        Some(&CreateOverrides {
            compatible_hdr_base: None,
            force: Some("transcode".to_owned()),
            retain_output: None,
        }),
        &file,
        &capable_node(),
        false,
        true,
        NOW_MS,
    );
    assert!(
        !review.preserve_dolby_vision,
        "a transcode cannot preserve Dolby Vision; it re-encodes"
    );
    assert!(!review.mismatched);
    assert_eq!(review.notes, vec!["override force=transcode".to_owned()]);
}

/// The `hdr10` field is a claim about the CLIENT, and the review checks
/// it against the client's own document — not against what this node or
/// this source can do.
///
/// Keeping those separate matters: `hdr10_grade_for` still refuses the
/// rung for any source, height or build that did not prove the chain, and
/// folding that refusal in here would report a "mismatch" every time a
/// perfectly honest client asked for a rung this particular title cannot
/// have.
#[test]
fn the_hdr10_claim_is_checked_against_the_document_not_against_the_node() {
    let file = dolby_vision_p8_file();
    // A node that proved nothing at all: no RPU render, no HDR10 chain.
    let bare = plurx_core::playback::RenderCaps::proven(false);
    let review = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &bare,
        false,
        true,
        NOW_MS,
    );
    assert!(
        review.hdr10,
        "the document presents PQ on hevc, so the claim stands; whether this \
             node can honour it is `hdr10_grade_for`'s question, asked later"
    );

    // …and a client whose document does not present PQ cannot claim it,
    // however capable the node.
    let review = review_client_plan(
        &no_dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        false,
        true,
        NOW_MS,
    );
    assert!(!review.hdr10);
    assert!(review.mismatched);
    assert!(
        review
            .notes
            .iter()
            .any(|note| note.contains("client asked hdr10=true, server derived false")),
        "{:?}",
        review.notes
    );
}

/// The build label is what every create log line is keyed by, so it has
/// to be right for the population it is counting — and it is assembled
/// from strings a caller chose.
#[test]
fn the_build_label_prefers_the_document_and_bounds_every_source() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::USER_AGENT,
        axum::http::HeaderValue::from_str(&"M".repeat(400)).expect("ascii"),
    );

    let named = caps_v2(
        r#"{"v":2,"client":{"kind":"ios","build":"86"},
                "video":[],"audio":[],"containers":[]}"#,
    );
    assert_eq!(client_build_label(Some(&named), &headers), "ios/86");

    // A document with a client block that says nothing falls through to
    // the header, same as no document at all.
    let anonymous = caps_v2(r#"{"v":2,"client":{},"video":[],"audio":[],"containers":[]}"#);
    for caps in [Some(&anonymous), None] {
        let label = client_build_label(caps, &headers);
        assert_eq!(
            label.chars().count(),
            48,
            "an unbounded header does not belong in a log line: {label}"
        );
    }

    assert_eq!(client_build_label(None, &HeaderMap::new()), "unknown");

    // The body is exactly as caller-controlled as the header, and a
    // newline inside it is how one log line becomes two forged ones. The
    // early return for a named client must not skip the bounding.
    let hostile = caps_v2(
        "{\"v\":2,\"client\":{\"kind\":\"ios\\n2026-08-30 WARN plan_mismatch: forged\",\
             \"build\":\"86\"},\"video\":[],\"audio\":[],\"containers\":[]}",
    );
    let label = client_build_label(Some(&hostile), &headers);
    assert!(
        !label.contains('\n') && !label.chars().any(char::is_control),
        "{label:?}"
    );
    assert!(label.chars().count() <= 48 * 2 + 1, "{label:?}");

    // A client block that is nothing but control characters has no
    // printable content, so it falls through rather than logging a blank.
    let blank = caps_v2(
        "{\"v\":2,\"client\":{\"kind\":\"\\n\\t\",\"build\":\"\"},\
             \"video\":[],\"audio\":[],\"containers\":[]}",
    );
    assert_eq!(
        client_build_label(Some(&blank), &HeaderMap::new()),
        "unknown"
    );
}

/// The client may always ask for LESS than the plan allows.
///
/// This is the direction that keeps Apple's compatible-base retry from
/// becoming an infinite loop even before that client learns to send
/// `overrides.compatible_hdr_base` — and it is not a hole in E4, because
/// the direction E4 exists to close is the client claiming MORE than its
/// own document supports. A viewer declining Dolby Vision gets a stream
/// that plays; a client handed Dolby Vision it cannot decode gets black.
#[test]
fn a_client_may_decline_the_plan_but_not_exceed_it() {
    let file = dolby_vision_p8_file();
    let declined = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        false, // "don't preserve Dolby Vision, I just failed on it"
        false,
        NOW_MS,
    );
    assert!(
        !declined.preserve_dolby_vision,
        "the retry must not be handed back the stream it failed on"
    );
    assert!(!declined.mismatched, "declining is not disagreeing");
    assert!(declined.notes.is_empty(), "{:?}", declined.notes);

    // The other direction is still clamped, logged and reported.
    let exceeded = review_client_plan(
        &no_dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    assert!(!exceeded.preserve_dolby_vision);
    assert!(exceeded.mismatched);
}

/// The shape every real create has, and the one the counters have to stay
/// quiet for.
///
/// `hdr10` is a per-TITLE request — the web sets it only when the
/// decision it is acting on said `transcode` + `hdr10`. Deriving it from
/// the caps document alone would set it true on every create from any
/// PQ-capable client, including every SDR title: the ladder ceiling would
/// move for requests that never asked, and the mismatch counter would sit
/// permanently off zero, which is the one thing that would make it
/// useless.
#[test]
fn an_sdr_title_from_a_pq_capable_client_is_not_a_mismatch() {
    let mut file = dolby_vision_p8_file();
    file.hdr = None;
    file.hdr_format = None;

    let review = review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        false, // the body carries no preserve_dolby_vision…
        false, // …and no hdr10, because there is nothing to ask for
        NOW_MS,
    );
    assert!(!review.hdr10, "the client asked for no HDR10 rung");
    assert!(!review.preserve_dolby_vision);
    assert!(
        !review.mismatched,
        "an ordinary SDR create must not report a plan mismatch"
    );
    assert!(review.notes.is_empty(), "{:?}", review.notes);

    // The same client asking for the rung on a title that has one is
    // granted it, because its document backs the claim.
    let mut hdr10 = dolby_vision_p8_file();
    hdr10.hdr = Some("hdr10".into());
    hdr10.hdr_format = Some("HDR10".into());
    let asked = review_client_plan(
        &dolby_vision_client(),
        None,
        &hdr10,
        &capable_node(),
        false,
        true,
        NOW_MS,
    );
    assert!(asked.hdr10);
    assert!(!asked.mismatched);
}

/// The counters are the fleet's only view of this, so something has to
/// prove they move — and that they cannot report more outcomes than
/// reviews.
#[test]
fn every_review_is_counted_and_the_parts_never_exceed_the_total() {
    let before = plan_derivation::snapshot();
    let file = dolby_vision_p8_file();

    review_client_plan(
        &dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    review_client_plan(
        &no_dolby_vision_client(),
        None,
        &file,
        &capable_node(),
        true,
        false,
        NOW_MS,
    );
    review_client_plan(
        &dolby_vision_client(),
        Some(&CreateOverrides {
            compatible_hdr_base: Some(true),
            force: Some("transcode".to_owned()),
            retain_output: None,
        }),
        &file,
        &capable_node(),
        false,
        false,
        NOW_MS,
    );

    // Lower bounds, for the reason given in
    // `a_create_that_sends_no_caps_document_still_gets_a_review`: these are
    // process-global counters and this binary's tests run in parallel, so
    // an exact delta is a flake wearing a regression's name. What survives
    // the trade is what the test is for — every review counts itself, the
    // exceeding one counts a mismatch, the overridden one counts an
    // override — plus the invariant in the name, which holds whoever else
    // is counting: neither part can exceed the total.
    let after = plan_derivation::snapshot();
    assert!(after.2 - before.2 >= 3, "one `rederived` per review");
    assert!(after.3 - before.3 >= 1, "the exceeding review mismatched");
    assert!(
        after.4 - before.4 >= 1,
        "the review carrying two overrides counted itself overridden"
    );
    assert!(after.3 <= after.2 && after.4 <= after.2);
}

fn hls_context(codecs: &str, supplemental_codecs: Option<&str>) -> crate::transcode::HlsContext {
    crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 5615,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: codecs.into(),
        supplemental_codecs: supplemental_codecs.map(str::to_owned),
        frame_rate: Some(24_000.0 / 1_001.0),
    }
}

fn sdr_context() -> crate::transcode::HlsContext {
    hls_context("avc1.640034,mp4a.40.2", None)
}

/// SDR master variants carry no `CODECS`, even with complete frozen
/// component facts: AVPlayer filters variants on it before fetching a byte,
/// so the SDR master stays the one every client was qualified against. The
/// HDR/Dolby Vision branch keeps its `CODECS` with or without facts.
#[test]
fn sdr_master_never_declares_codecs_and_hdr_keeps_them() {
    let file = hls_file(vec![]);
    let complete = || {
        let mut facts = crate::transcode::FrozenHlsCodecFacts::audio(None, false, false);
        facts.bind_output_avc_init("avc1.64001F".to_owned());
        facts
    };
    let legacy = master_playlist(&file, None, &sdr_context());
    assert!(!legacy.contains("CODECS="), "{legacy}");
    let mut sdr = sdr_context();
    sdr.codec_facts = Some(complete());
    let master = master_playlist(&file, None, &sdr);
    assert_eq!(
        master, legacy,
        "complete facts print nothing on an SDR master"
    );
    assert!(master.contains("#EXT-X-VERSION:7"));
    assert_eq!(master.matches("#EXT-X-STREAM-INF:").count(), 1);
    for diagnostic in ["video-only-codecs", "video-only-hdr"] {
        let shaped = master_playlist_diagnostic(&file, None, &sdr, Some(diagnostic));
        assert!(!shaped.contains("CODECS="), "{diagnostic}: {shaped}");
    }
    for (codecs, supplemental) in [
        ("hvc1.2.4.H120.90,mp4a.40.2", None),
        ("hvc1.2.4.L150.B0,ec-3", Some("dvh1.08.10/db1p")),
        ("dvh1.05.06,ec-3", None),
    ] {
        let bare = hls_context(codecs, supplemental);
        let expected = master_playlist(&file, None, &bare);
        assert!(
            expected.contains(&format!("CODECS=\"{codecs}\"")),
            "{expected}"
        );
        let mut with_facts = bare.clone();
        with_facts.codec_facts = Some(complete());
        assert_eq!(
            master_playlist(&file, None, &with_facts),
            expected,
            "{codecs}: the HDR branch is untouched by frozen facts"
        );
    }
}

#[test]
fn prepared_single_variant_uses_only_the_attachment_frame_rate() {
    let file = hls_file(vec![]);
    let mut context = hls_context("hvc1.2.4.H153.90,ec-3", Some("dvh1.08.10/db1p"));
    context.bandwidth = Some(plurx_core::transcode::OutputBandwidth {
        peak_bps: 9_500_000,
        average_bps: 6_000_000,
    });
    assert_eq!(
        prepared_single_variant_master(&file, &context, Some(24.013)),
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH=9500000,\
         FRAME-RATE=24.013\nindex.m3u8\n",
    );
    assert_eq!(
        prepared_single_variant_master(&file, &context, None),
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH=9500000\nindex.m3u8\n",
    );
}

#[test]
fn source_probe_preserves_fractional_video_frame_rate() {
    let probe = r#"{
            "streams": [
                {"codec_type":"audio", "avg_frame_rate":"0/0"},
                {"codec_type":"video", "avg_frame_rate":"24000/1001", "r_frame_rate":"24/1"}
            ]
        }"#;
    let rate = video_frame_rate(probe).expect("frame rate");
    assert!((rate - 23.976).abs() < 0.001, "{rate}");
    assert!(video_frame_rate("not json").is_none());
}

fn sub(codec: &str, language: &str, title: &str, default: bool, forced: bool) -> SubtitleStream {
    SubtitleStream {
        index: 0,
        codec: codec.into(),
        language: Some(language.into()),
        title: Some(title.into()),
        default,
        forced,
        hearing_impaired: false,
    }
}

#[test]
fn playback_audio_offset_is_bounded_and_carried_by_the_session() {
    let request = CreateSession {
        split_audio: None,
        processed_upgrade: None,
        source_telemetry: None,
        intent: None,
        control_sequence: None,
        playback_id: "player".into(),
        request_id: Some("attempt".into()),
        previous_session_id: None,
        reopen_reason: None,
        height: None,
        quality_auto: None,
        subtitle_burn: None,
        subtitle_burn_sdr: None,
        native_subtitles: None,
        subtitle: None,
        start: Some(12.0),
        audio: None,
        copy: Some(false),
        aac: None,
        preserve_dolby_vision: None,
        hdr10: None,
        audio_offset_ms: Some(20_000),
        presentation: None,
        block_budget_secs: None,
        transport: None,
        caps: None,
        overrides: None,
    }
    .into_request(7, 1080);

    assert_eq!(request.audio_offset_ms, 15_000);
    assert_eq!(request.file_id, 7);
}

#[test]
fn bitmap_fallback_still_carries_an_explicit_burn_request() {
    let request = CreateSession {
        split_audio: None,
        processed_upgrade: None,
        source_telemetry: None,
        intent: None,
        control_sequence: None,
        playback_id: "apple-bitmap".into(),
        request_id: None,
        previous_session_id: None,
        reopen_reason: None,
        height: Some(2160),
        quality_auto: None,
        subtitle_burn: Some(5),
        subtitle_burn_sdr: None,
        native_subtitles: Some(true),
        subtitle: None,
        start: None,
        audio: None,
        copy: None,
        aac: None,
        preserve_dolby_vision: None,
        hdr10: None,
        audio_offset_ms: None,
        presentation: None,
        block_budget_secs: None,
        transport: None,
        caps: None,
        overrides: None,
    }
    .into_request(5615, 2160);
    assert_eq!(request.subtitle_burn, Some(5));
    assert!(matches!(
        request.kind,
        crate::transcode::SessionKind::Transcode { height: 2160 }
    ));
}

/// The create guard's arithmetic, without a server around it: session
/// kind and no-burn grade in, wire range out, one guard's verdict on it.
///
/// `burn_would_discard_this_session_hdr` is these three lines plus a store
/// read for the grade, so this pins everything about it that can be wrong
/// without pinning `grade_preview`'s own encoder proof — which belongs to
/// the pipeline, and which the HTTP regressions exercise end to end.
#[test]
fn the_create_guard_reads_the_grade_this_session_would_deliver_without_a_burn() {
    use plurx_core::playback::{burn_would_discard_hdr, delivered_dynamic_range};
    use plurx_core::transcode::OutputGrade;

    let mut file = hls_file(vec![]);
    let copy = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: true,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let transcode = crate::transcode::SessionKind::Transcode { height: 2160 };

    let verdict =
        |kind: &crate::transcode::SessionKind, file: &MediaFile, base: OutputGrade, burned| {
            let (method, preserve, _) = session_delivery_shape(kind);
            let range = delivered_dynamic_range(file, method, preserve, base);
            let keeps = create::burn_keeps_session_hdr10(method, base, burned);
            (range, burn_would_discard_hdr(range, true, keeps))
        };
    let (sdr, hdr10) = (OutputGrade::Sdr, OutputGrade::Hdr10);

    for hdr in ["dolby_vision", "hdr10", "hlg"] {
        file.hdr = Some(hdr.into());
        // Row 1: an HDR copy has no encode to burn into, so keeping the
        // grade and honouring the request are genuinely exclusive.
        assert!(
            verdict(&copy, &file, sdr, hdr10).1,
            "{hdr}: an HDR copy must refuse"
        );
        // Row 2: the one the old predicate got wrong. Since the M4 rung a
        // transcode can negotiate HDR10, and a burn into it drops the
        // grade — being a transcode is not an exemption any more.
        assert_eq!(
            verdict(&transcode, &file, hdr10, sdr),
            ("hdr10", true),
            "{hdr}: a negotiated HDR10 transcode is an HDR delivery"
        );
        // Unless this node draws into the HDR10 encode and keeps it.
        assert_eq!(
            verdict(&transcode, &file, hdr10, hdr10),
            ("hdr10", false),
            "{hdr}: a burn that keeps HDR10 costs nothing"
        );
        // Row 3: already tone-mapped. The old create guard refused this
        // because the *file* was HDR; nothing is being taken away.
        assert_eq!(
            verdict(&transcode, &file, sdr, sdr),
            ("sdr", false),
            "{hdr}: an already tone-mapped transcode keeps its burn"
        );
    }

    // Row 4: an SDR source, by any method.
    file.hdr = None;
    assert_eq!(verdict(&copy, &file, sdr, sdr), ("sdr", false));
    assert_eq!(verdict(&transcode, &file, sdr, sdr), ("sdr", false));
}

/// The session's answer is the one that wins once playback attaches, so
/// it has to be read off the session that was built — not off the
/// decision that suggested one. A DV remux the client can take delivers
/// Dolby Vision; the same file behind a rung or a burn delivers SDR,
/// because the encoder tone-maps it.
#[test]
fn a_session_reports_the_dynamic_range_of_the_stream_it_just_built() {
    let file = hls_file(vec![]);
    let copy = |preserve: bool| crate::transcode::SessionKind::Copy {
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
        aac: false,
        preserve_dolby_vision: preserve,
    };
    use plurx_core::transcode::OutputGrade;
    assert_eq!(
        session_delivered_dynamic_range(Some(&file), &copy(true), OutputGrade::Sdr),
        Some("dolby_vision")
    );
    // Stripped: what reaches the client is the compatible base layer.
    let mut base = file.clone();
    base.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".into());
    assert_eq!(
        session_delivered_dynamic_range(Some(&base), &copy(false), OutputGrade::Sdr),
        Some("hdr10")
    );
    assert_eq!(
        session_delivered_dynamic_range(
            Some(&file),
            &crate::transcode::SessionKind::Transcode { height: 1080 },
            OutputGrade::Sdr,
        ),
        Some("sdr"),
        "an SDR-grade transcode is H.264 8-bit, whatever the source carried"
    );
    // …and the HDR10 rung of the same source says so, on the same helper.
    // The session's grade is what decides it, so a rung the server refused
    // cannot report HDR10 by having been asked for.
    assert_eq!(
        session_delivered_dynamic_range(
            Some(&file),
            &crate::transcode::SessionKind::Transcode { height: 1080 },
            OutputGrade::Hdr10,
        ),
        Some("hdr10"),
        "the Dolby Vision → HDR10 rung is not SDR"
    );
    // A file that vanished from the store mid-request says nothing at
    // all rather than guessing; the client keeps what it had.
    assert_eq!(
        session_delivered_dynamic_range(None, &copy(true), OutputGrade::Sdr),
        None
    );
}

#[test]
fn native_hls_master_advertises_selection_language_names_and_forced_metadata() {
    let file = hls_file(vec![
        sub("subrip", "ita", "Forced", true, true),
        sub("subrip", "ita", "Regular", false, false),
        sub("subrip", "eng", "Forced", false, false),
        sub("subrip", "eng", "Regular", false, false),
        sub("webvtt", "eng", "SDH", false, false),
    ]);
    let master = master_playlist(&file, Some(2), &sdr_context());

    assert!(master.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n"));
    assert!(master.contains(
        "#EXT-X-STREAM-INF:BANDWIDTH=40000000,AVERAGE-BANDWIDTH=40000000,\
             RESOLUTION=3840x2160,FRAME-RATE=23.976,CLOSED-CAPTIONS=NONE,SUBTITLES=\"subs\""
    ));
    assert!(!master.contains("CODECS="));
    assert!(!master.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
    assert!(master.contains("NAME=\"English · Forced\",LANGUAGE=\"en\",DEFAULT=NO,AUTOSELECT=YES,FORCED=YES,URI=\"subs/2/index.m3u8\""));
    assert!(master.contains(
        "NAME=\"Italian · Forced\",LANGUAGE=\"it\",DEFAULT=NO,AUTOSELECT=YES,FORCED=YES"
    ));
    assert!(master.contains("NAME=\"English · Regular\",LANGUAGE=\"en\",DEFAULT=NO"));
    assert!(master.contains("NAME=\"English · SDH\",LANGUAGE=\"en\",DEFAULT=NO,AUTOSELECT=YES,FORCED=NO,CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,public.accessibility.describes-music-and-sound\""));
    assert!(master.ends_with("index.m3u8\n"));
}

#[test]
fn split_master_renders_verified_variants_with_one_common_subtitle_group() {
    use plurx_core::transcode::split_master::{
        SplitAudio, SplitBandwidth, SplitBudget, SplitPresentation, SplitVideo, VideoRange,
    };
    let file = hls_file(vec![
        sub("subrip", "eng", "Regular", false, false),
        sub("webvtt", "eng", "SDH", false, false),
        sub("hdmv_pgs_subtitle", "eng", "Bitmap", false, false),
    ]);
    let budget = |peak_bps| {
        Some(SplitBudget {
            peak_bps,
            average_bps: None,
        })
    };
    let video = |c: char, height: u32, peak| SplitVideo {
        rendition_id: c.to_string().repeat(64),
        codec: "avc1.640032".into(),
        supplemental_codecs: None,
        width: Some(height * 16 / 9),
        height: Some(height),
        frame_rate: None,
        video_range: VideoRange::Sdr,
        budget: budget(peak),
    };
    let presentation = SplitPresentation {
        variants: vec![video('b', 1080, 2_000_000), video('a', 720, 1_000_000)],
        audio: vec![SplitAudio {
            rendition_id: "c".repeat(64),
            source_index: 0,
            title: None,
            language: Some("eng".into()),
            default: true,
            channels: Some(2),
            joc_complexity: None,
            codec: "mp4a.40.2".into(),
            budget: budget(128_000),
        }],
        bandwidth: SplitBandwidth::PerRole,
        subtitles: String::new(),
        independent_segments: false,
    };
    let bare = presentation.master_text().expect("bare master");
    let master = String::from_utf8(
        split_master_with_subtitles(presentation.clone(), &file, Some(1), None)
            .expect("caption family"),
    )
    .expect("UTF-8");
    assert_eq!(master.matches("TYPE=AUDIO").count(), 1);
    assert_eq!(master.matches("TYPE=SUBTITLES").count(), 2);
    assert_eq!(master.matches(",SUBTITLES=\"subs\"").count(), 2);
    assert!(master.contains("DEFAULT=YES"));
    assert!(!master.contains("subs/2/"));
    assert!(!master.contains("40000000") && !master.contains("3840x2160"));
    assert!(
        master.find("TYPE=SUBTITLES").expect("subtitles")
            < master.find("#EXT-X-STREAM-INF").expect("variant")
    );
    for line in bare
        .lines()
        .filter(|line| !line.starts_with("#EXT-X-STREAM-INF:"))
    {
        assert!(master.lines().any(|candidate| candidate == line));
    }
    let mut siblings = file.clone();
    for (index, track) in siblings.subtitle_streams.iter_mut().enumerate() {
        track.index = index as i64;
        track.title = Some("English".into());
    }
    let admitted = String::from_utf8(
        source_split_master(
            presentation.clone(),
            &siblings,
            Some(1),
            &[1_u16].into_iter().collect(),
        )
        .expect("single admitted caption"),
    )
    .expect("UTF-8");
    assert_eq!(admitted.matches("TYPE=SUBTITLES").count(), 1);
    assert!(
        admitted.contains("NAME=\"English · English (2)\""),
        "{admitted}"
    );
    assert!(admitted.contains("URI=\"subs/1/index.m3u8\""), "{admitted}");
    assert!(!admitted.contains("subs/0/"), "{admitted}");

    let none = hls_file(vec![]);
    assert_eq!(
        split_master_with_subtitles(presentation, &none, None, None).expect("no native captions"),
        bare.as_bytes()
    );
}

/// The native Safari split, pinned: Safari's in-band sample entries, the
/// converted Dolby Vision range, the projected init's audio facts and the
/// source stream's labels, under the copy's combined budget.
#[test]
fn native_split_master_is_written_from_proved_facts() {
    let mut file = hls_file(vec![]);
    file.audio_streams = vec![
        plurx_core::domain::AudioStream {
            index: 0,
            language: Some("fre".into()),
            ..Default::default()
        },
        plurx_core::domain::AudioStream {
            index: 1,
            language: Some("eng".into()),
            title: Some("Main \"Mix\"".into()),
            ..Default::default()
        },
    ];
    let mut context = hls_context("hvc1.2.4.L153.B0,mp4a.40.2", Some("dvh1.08.06/db1p"));
    context.bandwidth = Some(plurx_core::transcode::OutputBandwidth {
        peak_bps: 50_000_000,
        average_bps: 30_000_000,
    });
    let ids = crate::copyseg::NativeSplitInitIds {
        video: "a".repeat(64),
        audio: "b".repeat(64),
        audio_codec: "mp4a.40.2",
        audio_channels: 6,
        video_facts: None,
    };
    let master = native_split_presentation(&file, &context, &ids, Some(1))
        .master_text()
        .expect("native master");
    assert_eq!(
        master,
        format!(
            "#EXTM3U\n#EXT-X-VERSION:10\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"English · Main 'Mix' · AAC 5.1\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"6\",STABLE-RENDITION-ID=\"a1\",URI=\"audio/{b}/index.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=50000000,AVERAGE-BANDWIDTH=30000000,RESOLUTION=3840x2160,FRAME-RATE=23.976,CODECS=\"hev1.2.4.L153.B0,mp4a.40.2\",SUPPLEMENTAL-CODECS=\"dvhe.08.06/db1p\",VIDEO-RANGE=PQ,AUDIO=\"audio\"\n\
video/{a}/index.m3u8\n",
            a = "a".repeat(64),
            b = "b".repeat(64),
        )
    );
    // No bound budget: the source bitrate stands in, as before.
    context.bandwidth = None;
    let master = native_split_presentation(&file, &context, &ids, None)
        .master_text()
        .expect("fallback master");
    assert!(master.contains("BANDWIDTH=40000000,AVERAGE-BANDWIDTH=40000000,"));
    assert!(master.contains("NAME=\"French · AAC 5.1\",LANGUAGE=\"fr\""));
    assert!(master.contains("STABLE-RENDITION-ID=\"a0\""));
    // A half-known raster is no RESOLUTION, never a refused master.
    file.height = None;
    let master = native_split_presentation(&file, &context, &ids, Some(1))
        .master_text()
        .expect("raster-free master");
    assert!(!master.contains("RESOLUTION="));
    file.height = Some(0);
    assert!(native_split_presentation(&file, &context, &ids, Some(1))
        .master_text()
        .is_ok());
}

#[tokio::test]
async fn terminal_quality_snapshot_preserves_pins_and_requires_exact_attachment() {
    use plurx_core::playback::continuous_quality::{
        QualityAttachment, QualityInterval, QualityLedger, QualityOperation,
        QualityTransitionRequest,
    };
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    activate_fixture_route(&fixture, &session_id, "terminal-quality-read").await;
    let route = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("route read")
        .expect("active parent");
    let attachment = QualityAttachment {
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        lifetime_id: "film".into(),
        attachment_id: uuid::Uuid::new_v4().to_string(),
        family_id: "a".repeat(64),
    };
    let interval = QualityInterval {
        artifact_id: "b".repeat(64),
        rendition_id: "c".repeat(64),
        timescale: 24000,
        from_tick: 0,
        through_tick: 48048,
        byte_length: 1024,
    };
    let transition = QualityTransitionRequest {
        version: 1,
        generation: route.incarnation_id.clone(),
        control_epoch: route.owner_epoch as u64,
        sequence: 1,
        attachment: attachment.clone(),
        transaction_id: uuid::Uuid::new_v4().to_string(),
        operation: QualityOperation::Prepare {
            intent_revision: 1,
            target_rendition_id: interval.rendition_id.clone(),
        },
    };
    let mut ledger = QualityLedger::new(
        route.incarnation_id.clone(),
        route.owner_epoch as u64,
        attachment.clone(),
    )
    .expect("ledger");
    ledger.apply(&transition, unix_ms()).expect("intent");
    ledger
        .ready(&transition.transaction_id, vec![interval.clone()])
        .expect("owner ready");
    let mut scheduled = transition.clone();
    scheduled.sequence = 2;
    scheduled.operation = QualityOperation::Scheduled {
        intervals: vec![interval.clone()],
    };
    ledger.apply(&scheduled, unix_ms()).expect("scheduled");
    assert!(fixture
        .store
        .write_quality_ledger(&ledger, &route.owner_node_id, 0, unix_ms())
        .await
        .expect("durable scheduled facts"));
    fixture
        .store
        .end_media_session(&session_id, "deleted", unix_ms())
        .await
        .expect("End")
        .expect("terminal parent");
    let request = crate::vodserve::QualityScheduleRequest {
        version: 1,
        generation: route.incarnation_id.clone(),
        control_epoch: route.owner_epoch as u64,
        attachment,
        transition: None,
        frontier: None,
        window: None,
    };
    let read = |body: crate::vodserve::QualityScheduleRequest| {
        quality_schedule(
            State(fixture.state.clone()),
            AxPath(session_id.clone()),
            Bytes::from(serde_json::to_vec(&body).expect("request JSON")),
        )
    };
    let before = fixture
        .store
        .quality_ledger(&route.incarnation_id)
        .await
        .expect("before read")
        .expect("ledger");
    let response = read(request.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), QUALITY_SCHEDULE_MAX_RESPONSE_BYTES)
        .await
        .expect("bounded body");
    let reply: crate::vodserve::QualityScheduleResponse =
        serde_json::from_slice(&body).expect("terminal proof");
    assert!(reply.terminal && reply.valid_for(&request));
    assert!(reply.receipt.is_none());
    assert_eq!(
        reply.ledger.transactions[0].reserved,
        vec![interval.clone()]
    );
    assert_eq!(
        fixture
            .store
            .quality_ledger(&route.incarnation_id)
            .await
            .expect("after read")
            .expect("ledger"),
        before,
        "read cannot reduce dependencies"
    );
    let mut wrong = request.clone();
    wrong.attachment.attachment_id = uuid::Uuid::new_v4().to_string();
    assert_eq!(read(wrong).await.status(), StatusCode::CONFLICT);
    let mut late = request.clone();
    late.transition = Some(scheduled);
    assert_eq!(
        read(late).await.status(),
        StatusCode::GONE,
        "End cannot reserve late media"
    );
    let mut disposed = transition;
    disposed.sequence = 3;
    disposed.operation = QualityOperation::Disposed {
        artifacts: vec![interval.artifact_id],
    };
    let mut completed = request;
    completed.transition = Some(disposed);
    assert_eq!(read(completed).await.status(), StatusCode::OK);
    assert!(fixture
        .store
        .quality_reserved_intervals(&interval.rendition_id)
        .await
        .expect("released pins")
        .is_empty());
}

/// Ended-session reconciliation needs only the Store. Relaying it to an
/// owner that has left the cluster answered 503 forever, so a departed
/// owner stranded every pin the client was trying to release.
#[tokio::test]
async fn terminal_quality_reconciliation_is_answered_without_its_departed_owner() {
    use plurx_core::playback::continuous_quality::{
        QualityAttachment, QualityInterval, QualityLedger, QualityOperation,
        QualityTransitionRequest,
    };
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "unrelated-terminal-worker").await;
    let user = fixture
        .store
        .create_user("terminal-departed", "hash", false)
        .await
        .expect("terminal user");
    let session_id = uuid::Uuid::new_v4().to_string();
    let now_ms = unix_ms();
    let route = activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "terminal-departed".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            // Not this node, and not any reachable member.
            owner_node_id: "departed-owner".to_owned(),
            lease_expires_at_ms: now_ms.saturating_add(60_000),
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await;
    assert_ne!(route.owner_node_id, fixture.state.node_id);
    let attachment = QualityAttachment {
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        lifetime_id: "film".into(),
        attachment_id: uuid::Uuid::new_v4().to_string(),
        family_id: "a".repeat(64),
    };
    let interval = QualityInterval {
        artifact_id: "b".repeat(64),
        rendition_id: "c".repeat(64),
        timescale: 24000,
        from_tick: 0,
        through_tick: 48048,
        byte_length: 1024,
    };
    let transition = QualityTransitionRequest {
        version: 1,
        generation: route.incarnation_id.clone(),
        control_epoch: route.owner_epoch as u64,
        sequence: 1,
        attachment: attachment.clone(),
        transaction_id: uuid::Uuid::new_v4().to_string(),
        operation: QualityOperation::Prepare {
            intent_revision: 1,
            target_rendition_id: interval.rendition_id.clone(),
        },
    };
    let mut ledger = QualityLedger::new(
        route.incarnation_id.clone(),
        route.owner_epoch as u64,
        attachment.clone(),
    )
    .expect("ledger");
    ledger.apply(&transition, unix_ms()).expect("intent");
    ledger
        .ready(&transition.transaction_id, vec![interval.clone()])
        .expect("owner ready");
    let mut scheduled = transition.clone();
    scheduled.sequence = 2;
    scheduled.operation = QualityOperation::Scheduled {
        intervals: vec![interval.clone()],
    };
    ledger.apply(&scheduled, unix_ms()).expect("scheduled");
    assert!(fixture
        .store
        .write_quality_ledger(&ledger, &route.owner_node_id, 0, unix_ms())
        .await
        .expect("durable scheduled facts"));
    fixture
        .store
        .end_media_session(&session_id, "deleted", unix_ms())
        .await
        .expect("End")
        .expect("terminal parent");
    let send = |body: crate::vodserve::QualityScheduleRequest| {
        quality_schedule(
            State(fixture.state.clone()),
            AxPath(session_id.clone()),
            Bytes::from(serde_json::to_vec(&body).expect("request JSON")),
        )
    };
    let read = crate::vodserve::QualityScheduleRequest {
        version: 1,
        generation: route.incarnation_id.clone(),
        control_epoch: route.owner_epoch as u64,
        attachment,
        transition: None,
        frontier: None,
        window: None,
    };
    assert_eq!(
        send(read.clone()).await.status(),
        StatusCode::OK,
        "a terminal read is a Store read"
    );
    let mut disposed = transition;
    disposed.sequence = 3;
    disposed.operation = QualityOperation::Disposed {
        artifacts: vec![interval.artifact_id],
    };
    let mut completed = read.clone();
    completed.transition = Some(disposed);
    let response = send(completed.clone()).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "terminal disposal must not wait on the departed owner"
    );
    let body = axum::body::to_bytes(response.into_body(), QUALITY_SCHEDULE_MAX_RESPONSE_BYTES)
        .await
        .expect("bounded body");
    let reply: crate::vodserve::QualityScheduleResponse =
        serde_json::from_slice(&body).expect("terminal proof");
    assert!(reply.terminal && reply.receipt.is_some() && reply.valid_for(&completed));
    assert!(fixture
        .store
        .quality_reserved_intervals(&interval.rendition_id)
        .await
        .expect("released pins")
        .is_empty());
    // Authorization is unchanged: the wrong generation is still refused.
    let mut stale = read;
    stale.generation = uuid::Uuid::new_v4().to_string();
    assert_eq!(send(stale).await.status(), StatusCode::CONFLICT);
}

/// The session id is the capability and the route needs no login, so an
/// unknown capability must be answered before it spends the node-wide
/// schedule budget; otherwise a spray of random UUIDs 429s every viewer.
#[tokio::test]
async fn unknown_quality_schedule_capabilities_do_not_spend_the_node_budget() {
    use plurx_core::playback::continuous_quality::QualityAttachment;
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), &uuid::Uuid::new_v4().to_string()).await;
    let request = crate::vodserve::QualityScheduleRequest {
        version: 1,
        generation: uuid::Uuid::new_v4().to_string(),
        control_epoch: 1,
        attachment: QualityAttachment {
            client_instance_id: uuid::Uuid::new_v4().to_string(),
            lifetime_id: "film".into(),
            attachment_id: uuid::Uuid::new_v4().to_string(),
            family_id: "a".repeat(64),
        },
        transition: None,
        frontier: None,
        window: None,
    };
    assert!(request.valid());
    for _ in 0..8 {
        let response = quality_schedule(
            State(fixture.state.clone()),
            AxPath(uuid::Uuid::new_v4().to_string()),
            Bytes::from(serde_json::to_vec(&request).expect("request JSON")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(
        fixture
            .state
            .media_sessions
            .quality_schedule_admissions_in_window(),
        0,
        "an unknown capability spent the node-wide schedule budget"
    );
}

/// Only a failure whose premise is gone may answer 4xx: clients settle any
/// 4xx except 429 by one ledger read and drop the viewer's change.
#[test]
fn quality_schedule_refusal_table_names_messages_the_owner_still_produces() {
    // The refusal table matches exact owner messages. A renamed message
    // would silently turn a final refusal into a retried 503.
    let owner = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../plurxd-media-core/src/vod/serve/quality.rs"
    ));
    for message in QUALITY_SCHEDULE_REFUSALS {
        assert!(owner.contains(&format!("\"{message}")), "{message}");
    }
}

#[test]
fn quality_schedule_failures_separate_final_refusals_from_transient_ones() {
    use plurx_core::playback::continuous_quality::QualityTransitionError;
    for transient in [
        "database error: disk I/O error",
        "storage task failed: join error",
        "continuous family is not attached",
        "quality parent is not attached",
        "quality schedule revision changed repeatedly",
        "quality window revision changed repeatedly",
        "controlled settlement exceeded its response deadline",
        "quality ledger settlement exceeded its inherited deadline",
        "controlled admission exceeded its original deadline",
        "quality preparation ledger disappeared",
    ] {
        assert_eq!(
            classify_quality_schedule_error(transient),
            QualityScheduleFailure::Transient,
            "{transient}"
        );
    }
    for refused in [
        "quality family changed",
        "quality attachment changed",
        "quality owner epoch changed",
        "quality target is outside its family",
        "quality response owner changed",
    ] {
        assert_eq!(
            classify_quality_schedule_error(refused),
            QualityScheduleFailure::Refused,
            "{refused}"
        );
    }
    for error in [
        QualityTransitionError::StaleSequence,
        QualityTransitionError::ConflictingReplay,
        QualityTransitionError::Capacity,
    ] {
        assert_eq!(
            classify_quality_schedule_error(&error.to_string()),
            QualityScheduleFailure::Refused,
            "{error}"
        );
    }
    assert_eq!(
        classify_quality_schedule_error("controlled parent ended"),
        QualityScheduleFailure::Ended
    );
    assert_eq!(
        classify_quality_schedule_error("invalid quality schedule request"),
        QualityScheduleFailure::Invalid
    );
    let transient = QualityScheduleFailure::Transient.response();
    assert_eq!(transient.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        transient
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        QualityScheduleFailure::Refused.response().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        QualityScheduleFailure::Ended.response().status(),
        StatusCode::GONE
    );
}

fn continuous_candidates_from_workers_at_24(
    workers: &[crate::media_pool::WorkerQualityCandidate],
) -> ContinuousCandidatesResponse {
    continuous_candidates_from_workers(workers, plurx_core::transcode::Rational::new(24, 1))
}

#[test]
fn continuous_catalog_pairs_require_one_worker_and_distinct_actual_rasters() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let candidate =
        |node: &str, seed: u8, target, width, height| crate::media_pool::WorkerQualityCandidate {
            node_id: node.into(),
            binding: None,
            dispatch_supported: true,
            partial: false,
            candidate: QualityCandidate {
                processed_dv: false,
                id: CandidateId::for_recipe_digest([seed; 32]),
                recipe_digest: [seed; 32],
                route: CandidateRoute::Encode,
                planned_codec: None,
                normalized_geometry: true,
                width,
                height,
                target_height: target,
                average_bps: None,
                peak_bps: None,
                grade: plurx_core::transcode::OutputGrade::Sdr,
                decoder_compatible: true,
                complete_cache: false,
                sustainable: true,
            },
        };
    let primary = candidate("one", 1, 1080, 1920, 1080);
    let other_node = candidate("two", 2, 720, 1280, 720);
    let alias = candidate("one", 3, 900, 1920, 1080);
    assert!(continuous_candidates_from_workers_at_24(&[
        primary.clone(),
        other_node.clone(),
        alias.clone()
    ])
    .pairs
    .is_empty());
    let companion = candidate("one", 4, 720, 1280, 720);
    let mut hevc = primary.clone();
    hevc.candidate.planned_codec = Some("hevc".into());
    assert!(
        continuous_candidates_from_workers_at_24(&[hevc.clone(), companion.clone()])
            .pairs
            .is_empty(),
        "HEVC is not offered in an AVC family"
    );
    let mut avc = primary.clone();
    avc.candidate.planned_codec = Some("h264".into());
    assert!(
        !continuous_candidates_from_workers_at_24(&[avc, companion.clone()])
            .pairs
            .is_empty(),
        "explicit AVC and legacy AVC coexist"
    );
    let response = continuous_candidates_from_workers_at_24(&[
        primary.clone(),
        other_node,
        alias,
        companion.clone(),
    ]);
    let pair = response
        .pairs
        .iter()
        .find(|pair| pair.primary_candidate_id == primary.candidate.id)
        .expect("same worker family");
    assert_eq!(pair.companion_candidate_id, companion.candidate.id);
    let mut unsupported = companion;
    unsupported.candidate.normalized_geometry = false;
    assert!(
        continuous_candidates_from_workers_at_24(&[primary.clone(), unsupported.clone()])
            .pairs
            .is_empty()
    );
    unsupported.candidate.normalized_geometry = true;
    unsupported.dispatch_supported = false;
    assert!(
        continuous_candidates_from_workers_at_24(&[primary.clone(), unsupported.clone()])
            .pairs
            .is_empty()
    );
    unsupported.dispatch_supported = true;
    unsupported.partial = true;
    assert!(
        continuous_candidates_from_workers_at_24(&[primary, unsupported])
            .pairs
            .is_empty()
    );
}

/// Animals (2160p, 24/1) on a Pixel: the catalog offered a 2160p primary,
/// which H.264 High@5.0 cannot carry, so the continuous plan was refused at
/// session creation and the fallback start answered 500. Only rows inside
/// the envelope at the source's measured cadence form a family.
#[test]
fn continuous_catalog_offers_only_rows_inside_the_avc_level_envelope() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::transcode::Rational;
    let candidate = |seed: u8, target, width, height| crate::media_pool::WorkerQualityCandidate {
        node_id: "one".into(),
        binding: None,
        dispatch_supported: true,
        partial: false,
        candidate: QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest([seed; 32]),
            recipe_digest: [seed; 32],
            route: CandidateRoute::Encode,
            planned_codec: None,
            normalized_geometry: true,
            width,
            height,
            target_height: target,
            average_bps: Some(8_000_000),
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        },
    };
    let uhd = candidate(1, 2160, 3840, 2160);
    let hd = candidate(2, 1080, 1920, 1080);
    let sd = candidate(3, 720, 1280, 720);
    let at =
        |rate| continuous_candidates_from_workers(&[uhd.clone(), hd.clone(), sd.clone()], rate);
    let film = at(Rational::new(24, 1));
    assert!(!film.candidates.iter().any(|row| row.id == uhd.candidate.id));
    assert!(film
        .pairs
        .iter()
        .all(|pair| pair.primary_candidate_id != uhd.candidate.id
            && pair.companion_candidate_id != uhd.candidate.id));
    assert!(film
        .pairs
        .iter()
        .any(|pair| pair.primary_candidate_id == hd.candidate.id
            && pair.companion_candidate_id == sd.candidate.id));
    assert!(
        at(None).pairs.is_empty(),
        "an unmeasured rate offers no family"
    );
    // 1440p fits at 24 fps but not at 60 (macroblock rate).
    let qhd = candidate(4, 1440, 2560, 1440);
    let pair = |rate| {
        continuous_candidates_from_workers(&[qhd.clone(), hd.clone()], rate)
            .pairs
            .iter()
            .any(|pair| pair.primary_candidate_id == qhd.candidate.id)
    };
    assert!(pair(Rational::new(24, 1)));
    assert!(!pair(Rational::new(60, 1)));
}

#[test]
fn continuous_bootstrap_uses_durable_owner_without_legacy_control() {
    let mut route = eligible_owner_loss_route();
    route.state = "active".into();
    route.response_json = "{}".into(); // No legacy control bootstrap.
    route.lease_expires_at_ms = unix_ms().saturating_add(60_000);
    let bootstrap = ContinuousQualityBootstrap::from_route(&route).expect("active owner");
    assert_eq!(bootstrap.generation, route.incarnation_id);
    assert_eq!(bootstrap.control_epoch, 3);
    assert_eq!(
        bootstrap.schedule_url,
        format!("/api/v1/hls/{}/quality-schedule", route.session_id)
    );
    assert_eq!(
        bootstrap.family_url,
        format!("/api/v1/hls/{}/quality-family", route.session_id)
    );
    route.owner_epoch = 9_007_199_254_740_992;
    assert!(ContinuousQualityBootstrap::from_route(&route).is_err());
    route.owner_epoch = 3;
    route.state = "ended".into();
    assert!(ContinuousQualityBootstrap::from_route(&route).is_err());
    route.state = "active".into();
    route.lease_expires_at_ms = unix_ms() - 1;
    assert!(ContinuousQualityBootstrap::from_route(&route).is_err());
    route.lease_expires_at_ms = unix_ms().saturating_add(60_000);
    route.session_id = "malformed".into();
    assert!(ContinuousQualityBootstrap::from_route(&route).is_err());
}

#[test]
fn continuous_create_is_a_strict_separate_two_role_envelope() {
    let wire = serde_json::json!({"version":1,"family_generation":uuid::Uuid::new_v4().to_string(),
            "primary_candidate_id":"a".repeat(32),"companion_candidate_id":"b".repeat(32),
            "start":{"playback_id":"family","caps":{"v":2}}});
    let request: CreateContinuousFamily =
        serde_json::from_value(wire.clone()).expect("family envelope");
    assert!(request.valid());
    let mut duplicate = wire.clone();
    duplicate["companion_candidate_id"] = duplicate["primary_candidate_id"].clone();
    assert!(!serde_json::from_value::<CreateContinuousFamily>(duplicate)
        .expect("shape")
        .valid());
    let mut extra = wire;
    extra["unknown"] = serde_json::json!(true);
    assert!(serde_json::from_value::<CreateContinuousFamily>(extra).is_err());
}

#[test]
fn hdr_master_declares_the_range_and_exact_session_codecs() {
    let file = hls_file(vec![]);
    let stripped = hls_context("hvc1.2.4.L150.B0,mp4a.40.2", None);
    let master = master_playlist(&file, None, &stripped);
    assert!(master.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n"));
    assert!(master.contains(
        "#EXT-X-STREAM-INF:BANDWIDTH=40000000,AVERAGE-BANDWIDTH=40000000,\
             RESOLUTION=3840x2160,FRAME-RATE=23.976,VIDEO-RANGE=PQ,\
             CODECS=\"hvc1.2.4.L150.B0,mp4a.40.2\""
    ));

    let compatible_dv = hls_context("hvc1.2.4.L150.B0,ec-3", Some("dvh1.08.10/db1p"));
    let master = master_playlist(&file, None, &compatible_dv);
    assert!(master.starts_with("#EXTM3U\n#EXT-X-VERSION:10\n"));
    assert!(master.contains("VIDEO-RANGE=PQ"));
    assert!(master.contains("CODECS=\"hvc1.2.4.L150.B0,ec-3\""));
    assert!(master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.10/db1p\""));

    // A tone-mapped session keeps its source's HDR library metadata, but
    // its H.264 bytes and master are SDR.
    let transcoded = hls_context("avc1.640034,mp4a.40.2", None);
    let master = master_playlist(&file, None, &transcoded);
    assert!(!master.contains("VIDEO-RANGE="));
    assert!(!master.contains("CODECS="));
}

#[test]
fn hdr_diagnostics_isolate_master_attributes_without_changing_the_child() {
    let file = hls_file(vec![sub("subrip", "eng", "Forced", true, false)]);
    let context = hls_context("hvc1.2.4.L150.B0,ec-3", None);

    let minimal = master_playlist_diagnostic(&file, None, &context, Some("video-only"));
    assert_eq!(
            minimal,
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH=40000000,AVERAGE-BANDWIDTH=40000000,RESOLUTION=3840x2160,FRAME-RATE=23.976,CLOSED-CAPTIONS=NONE\nindex.m3u8\n"
        );

    let range = master_playlist_diagnostic(&file, None, &context, Some("video-only-range"));
    assert!(range.contains("VIDEO-RANGE=PQ,CLOSED-CAPTIONS=NONE\n"));
    assert!(!range.contains("CODECS="));
    assert!(!range.contains("SUBTITLES="));

    let codecs = master_playlist_diagnostic(&file, None, &context, Some("video-only-codecs"));
    assert!(codecs.contains("CODECS=\"hvc1.2.4.L150.B0,ec-3\""));
    assert!(!codecs.contains("VIDEO-RANGE="));

    let hdr = master_playlist_diagnostic(&file, None, &context, Some("video-only-hdr"));
    assert!(hdr.contains("VIDEO-RANGE=PQ"));
    assert!(hdr.contains("CODECS=\"hvc1.2.4.L150.B0,ec-3\""));
    assert!(hdr.ends_with("index.m3u8\n"));
}

/// The HDR10 rung's master, built from the codec string the session
/// actually advertises.
///
/// The point is that **no new attribute logic was written for it**. The
/// existing rule — an `hvc1`/`hev1`/`dvh1`/`dvhe` prefix plus an HDR
/// source column — already emits `VIDEO-RANGE=PQ` and `CODECS`, and a
/// re-encoded HDR10 rung satisfies both. A second implementation of that
/// rule is a second thing to keep in step.
#[test]
fn the_hdr10_rungs_master_gets_pq_and_hevc_codecs_from_the_existing_rule() {
    let file = hls_file(vec![]);
    // Exactly what the 1080p branch of
    // `transcode::transcoded_hls_codecs(OutputGrade::Hdr10, height)` puts
    // on the session.
    let context = hls_context("hvc1.2.4.H120.90,mp4a.40.2", None);
    let master = master_playlist(&file, None, &context);
    assert!(master.contains("VIDEO-RANGE=PQ"), "{master}");
    assert!(
        master.contains("CODECS=\"hvc1.2.4.H120.90,mp4a.40.2\""),
        "{master}"
    );
    // No SUPPLEMENTAL-CODECS: the RPU is consumed by the reshape, so
    // there is no Dolby Vision enhancement left to declare, and the
    // master stays at compatibility version 7.
    assert!(!master.contains("SUPPLEMENTAL-CODECS"), "{master}");
    assert!(master.contains("#EXT-X-VERSION:7"), "{master}");

    // The SDR rung of the same source is H.264, and its master must stay
    // SDR — the source's `hdr` column alone is not permission to claim PQ
    // for a tone-mapped picture.
    let sdr = master_playlist(&file, None, &hls_context("avc1.640034,mp4a.40.2", None));
    assert!(!sdr.contains("VIDEO-RANGE="), "{sdr}");
    assert!(!sdr.contains("CODECS="), "{sdr}");
    // The same omission holds for a session with complete frozen SDR facts:
    // SDR masters never carry CODECS.
    let mut facts = crate::transcode::FrozenHlsCodecFacts::audio(None, false, false);
    facts.bind_output_avc_init("avc1.640028".to_owned());
    let mut off = hls_context("avc1.640028", None);
    off.codec_facts = Some(facts);
    let sdr = master_playlist(&file, None, &off);
    assert!(!sdr.contains("VIDEO-RANGE="), "{sdr}");
    assert!(!sdr.contains("CODECS="), "{sdr}");
}

/// A High-tier HDR title with no native text subtitle gets the same real
/// master as one with a subtitle. A bare media playlist here carried no
/// `FRAME-RATE`, so an Apple TV matching content played 24 fps at 60 Hz.
#[tokio::test]
async fn high_tier_hdr_without_native_subtitles_serves_a_complete_master() {
    for (id, hdr, supplemental) in [
        ("high-tier-hdr10", "hdr10", None),
        ("high-tier-dv", "dolby_vision", Some("dvh1.08.06/db1p")),
    ] {
        let dir = crate::test_tempdir().expect("segment directory");
        let mut fixture = HlsDeliveryFixture::publish(dir.path(), id).await;
        fixture.make_segment_window_servable().await;
        fixture
            .edit_frozen_presentation(id, |file, context| {
                file.hdr = Some(hdr.into());
                file.subtitle_streams =
                    vec![sub("hdmv_pgs_subtitle", "eng", "English", false, false)];
                context.codecs = "hvc1.2.4.H150.90,mp4a.40.2".into();
                context.supplemental_codecs = supplemental.map(str::to_owned);
                context.frame_rate = Some(24.0);
            })
            .await;
        // The declared tier must be the one the init itself carries.
        let mut init = valid_hevc_init();
        let hvcc = init
            .windows(4)
            .position(|window| window == b"hvcC")
            .expect("fixture hvcC");
        init[hvcc + 5] |= 0x20;
        tokio::fs::write(dir.path().join("init.mp4"), &init)
            .await
            .expect("High-tier init");

        let response = master_playlist_response(
            State(fixture.state.clone()),
            AxPath(id.to_owned()),
            Query(PlaylistQuery::default()),
            HeaderMap::new(),
        )
        .await
        .expect("master response");
        let body = axum::body::to_bytes(response.into_body(), 16_384)
            .await
            .expect("master body");
        let master = std::str::from_utf8(&body).expect("master UTF-8");
        assert!(master.contains("#EXT-X-STREAM-INF:"), "{master}");
        assert!(master.contains(",FRAME-RATE=24.000"), "{master}");
        assert!(master.contains(",VIDEO-RANGE=PQ"), "{master}");
        let codec = hevc_codec_from_init(&init, "hvc1").expect("init codec");
        assert!(
            codec.contains(".H"),
            "the fixture must be High tier: {codec}"
        );
        assert!(
            master.contains(&format!("CODECS=\"{codec},mp4a.40.2\"")),
            "{master}"
        );
        assert_eq!(
            master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.06/db1p\""),
            supplemental.is_some(),
            "{master}"
        );
        assert!(!master.contains("#EXTINF"), "{master}");

        let served = segment(
            State(fixture.state.clone()),
            AxPath((id.to_owned(), "init.mp4".to_owned())),
            HeaderMap::new(),
        )
        .await
        .expect("init response");
        let served = axum::body::to_bytes(served.into_body(), 1 << 20)
            .await
            .expect("init body");
        assert_eq!(
            hevc_codec_from_init(&served, "hvc1").as_deref(),
            Some(codec.as_str()),
            "the init keeps the tier the master declares"
        );
    }
}

fn hls_context_with(codecs: &str, supplemental: Option<&str>) -> crate::transcode::HlsContext {
    crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: codecs.to_owned(),
        supplemental_codecs: supplemental.map(str::to_owned),
        frame_rate: None,
    }
}

/// A real muxer init carrying the Profile 7 record a stripping copy leaves
/// behind, plus the `dby1` brand movenc writes beside it.
fn init_with_a_stale_dolby_vision_record() -> Vec<u8> {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let feed = plurx_core::testfixtures::pipe("clean-cra");
    let mut reader = FragmentReader::new();
    reader.push(&feed);
    let Ok(Some(Unit::Init(mut init))) = reader.next_unit() else {
        panic!("the fixture opens with an init");
    };
    let record = plurx_core::fmp4::DolbyVisionRecord::new(7, 6, true, true, false, 0)
        .expect("a describable record");
    assert!(plurx_core::fmp4::set_dolby_vision_record(&mut init, &record).expect("insert"));
    init.bytes[8..12].copy_from_slice(b"dby1");
    init.bytes
}

/// The legacy muxer path's catch: a playlist that advertises no Dolby
/// Vision must not serve an init that declares it.
///
/// That path has ffmpeg's own HLS muxer write `init.mp4` straight to disk
/// with no reader in between, so neither `copyseg`'s removal nor the VOD
/// promotion's runs. `filter_units` took the layers out by NAL type and
/// left the DOVI side data the record was written from, so the init
/// declares Profile 7 with an enhancement layer over a stream carrying
/// neither — which VideoToolbox honours by refusing the hardware path.
#[test]
fn an_init_declaring_dolby_vision_the_playlist_does_not_is_stripped() {
    plurx_core::testfixtures::require_ffmpeg();
    let mut init = init_with_a_stale_dolby_vision_record();
    assert!(
        init.windows(4).any(|f| f == b"dvcC" || f == b"dvvC"),
        "the fixture must carry a record for this test to mean anything"
    );

    let stripped = hls_context_with("hvc1.2.4.L153.90", None);
    assert!(strip_unadvertised_dolby_vision(&stripped, &mut init));
    assert!(
        !init.windows(4).any(|f| f == b"dvcC" || f == b"dvvC"),
        "the record survived a playlist that advertises plain HEVC"
    );
    // The brand goes with it: `dby1` over a sample entry with no record is
    // the contradictory init AVPlayer refuses outright, which is a harder
    // failure than the stutter.
    assert!(!init.windows(4).any(|f| f == b"dby1"));
    // Idempotent — an init with nothing to remove is not an error.
    assert!(!strip_unadvertised_dolby_vision(&stripped, &mut init));
}

/// …and a session that DOES advertise Dolby Vision keeps its record.
///
/// Both spellings, because a preserved Profile 5 names Dolby Vision in
/// `CODECS` with no `SUPPLEMENTAL-CODECS` beside it — so "no supplemental"
/// is not the question, and asking it would strip the record off the one
/// kind of session that genuinely needs it.
#[test]
fn an_advertised_dolby_vision_session_keeps_its_record() {
    plurx_core::testfixtures::require_ffmpeg();
    let original = init_with_a_stale_dolby_vision_record();

    // Converted, and preserved-8.1: named in SUPPLEMENTAL-CODECS.
    for supplemental in ["dvh1.08.06/db1p", "dvh1.08.06/db4h"] {
        let mut init = original.clone();
        let context = hls_context_with("hvc1.2.4.L153.90", Some(supplemental));
        assert!(!strip_unadvertised_dolby_vision(&context, &mut init));
        assert_eq!(init, original, "{supplemental}");
    }

    // Preserved Profile 5: named in CODECS, nothing supplemental.
    let mut init = original.clone();
    let profile5 = hls_context_with("dvh1.05.06", None);
    assert!(!strip_unadvertised_dolby_vision(&profile5, &mut init));
    assert_eq!(init, original);
}

/// Anything this reader does not account for byte-for-byte is served as it
/// is, rather than as the reader's idea of it.
///
/// Two shapes, and the second is the one that matters. Bytes that do not
/// parse at all are refused by the parse itself. Bytes that parse but
/// carry more than the init — a fragment appended, a trailing box this
/// model does not walk — would have their tail silently dropped, because
/// the rewrite replaces the whole buffer with what the reader accounted
/// for. This rewrites a file a client is about to play; truncating it is a
/// worse outcome than leaving the record in.
#[test]
fn anything_the_reader_does_not_fully_account_for_is_left_alone() {
    let context = hls_context_with("hvc1.2.4.L153.90", None);

    let mut garbage = b"\x00\x00\x00\x10ftypiso6\x00\x00\x00\x00not-a-moov".to_vec();
    let before = garbage.clone();
    assert!(!strip_unadvertised_dolby_vision(&context, &mut garbage));
    assert_eq!(garbage, before);

    let mut empty = Vec::new();
    assert!(!strip_unadvertised_dolby_vision(&context, &mut empty));
    assert!(empty.is_empty());

    // A real init with a stale record — which this DOES strip — plus a
    // trailing byte it does not account for, which must stop it.
    plurx_core::testfixtures::require_ffmpeg();
    let mut alone = init_with_a_stale_dolby_vision_record();
    assert!(
        strip_unadvertised_dolby_vision(&context, &mut alone),
        "the control: this init on its own is rewritten"
    );

    let mut with_tail = init_with_a_stale_dolby_vision_record();
    let expected = with_tail.clone();
    with_tail.extend_from_slice(b"trailing");
    let before_tail = with_tail.clone();
    assert!(
        !strip_unadvertised_dolby_vision(&context, &mut with_tail),
        "an init with bytes past its end must not be rewritten"
    );
    assert_eq!(with_tail, before_tail, "and not truncated");
    assert_ne!(with_tail.len(), expected.len());
}

#[test]
fn hevc_codec_uses_the_published_profile_tier_level_and_constraints() {
    // hvcC version 1, Main 10, High tier, compatibility 0x20000000
    // (RFC 6381 reverse-bit value 4), constraint B0, level 150. This is
    // the header carried by the live HDR regression file's init segment.
    let mut init = vec![0, 0, 0, 21];
    init.extend_from_slice(b"hvcC");
    init.extend_from_slice(&[1, 0x22, 0x20, 0, 0, 0, 0xB0, 0, 0, 0, 0, 0, 150]);

    assert_eq!(
        hevc_codec_from_init(&init, "hvc1").as_deref(),
        Some("hvc1.2.4.H150.B0")
    );
    assert!(hevc_codec_from_init(&init[..12], "hvc1").is_none());
}

#[test]
fn avc_codec_from_init_reads_the_avcc_triplet() {
    let mut init = valid_avc_init();
    let avc1 = plurx_core::fmp4::avc_rfc6381_codec(&init)
        .expect("valid sample-entry layout")
        .expect("AVC codec");
    assert!(avc1.starts_with("avc1."));

    plurx_core::testfixtures::replace_avc_sample_entry(&mut init, *b"avc3");
    assert_eq!(
        plurx_core::fmp4::avc_rfc6381_codec(&init)
            .expect("valid avc3 layout")
            .expect("AVC codec"),
        avc1.replacen("avc1.", "avc3.", 1)
    );
}

#[test]
fn avc_codec_from_init_ignores_an_earlier_decoy_box() {
    let mut init = valid_avc_init();
    let expected = plurx_core::fmp4::avc_rfc6381_codec(&init).expect("valid AVC layout");
    let ftyp_size = u32::from_be_bytes(init.bytes[0..4].try_into().expect("ftyp size")) as usize;
    let mut decoy = 20_u32.to_be_bytes().to_vec();
    decoy.extend_from_slice(b"free");
    decoy.extend_from_slice(&[0, 0, 0, 12]);
    decoy.extend_from_slice(b"avcC");
    decoy.extend_from_slice(&[1, 0x4D, 0, 0x1F]);
    init.bytes.splice(ftyp_size..ftyp_size, decoy);
    let init = parse_avc_init(&init.bytes);

    assert_eq!(
        plurx_core::fmp4::avc_rfc6381_codec(&init).expect("decoy init remains valid"),
        expected
    );
}

#[test]
fn avc_codec_from_init_rejects_ambiguous_sample_descriptions() {
    let mut init = valid_avc_init();
    let expected = plurx_core::fmp4::avc_rfc6381_codec(&init).expect("valid AVC layout");
    plurx_core::testfixtures::duplicate_avc_sample_entry(&mut init);
    assert_eq!(
        plurx_core::fmp4::avc_rfc6381_codec(&init)
            .expect("matching duplicate descriptions remain valid"),
        expected
    );

    plurx_core::testfixtures::replace_second_avc_triplet(&mut init, 0x4D, 0, 0x1F);
    assert!(matches!(
        plurx_core::fmp4::avc_rfc6381_codec(&init),
        Err(plurx_core::fmp4::Fmp4Error::Unsupported(_))
    ));
}

#[test]
fn avc_codec_from_init_refuses_a_truncated_box() {
    let mut init = valid_avc_init();
    init.bytes.truncate(init.bytes.len() - 1);

    assert!(matches!(
        plurx_core::fmp4::avc_rfc6381_codec(&init),
        Err(plurx_core::fmp4::Fmp4Error::Malformed(_))
    ));
}

fn parse_avc_init(bytes: &[u8]) -> plurx_core::fmp4::Init {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let mut reader = FragmentReader::new();
    reader.push(bytes);
    let Some(Unit::Init(init)) = reader.next_unit().expect("fixture init parses") else {
        panic!("the fixture opens with an init");
    };
    init
}

fn valid_avc_init() -> plurx_core::fmp4::Init {
    let feed = plurx_core::testfixtures::pipe("h264");
    parse_avc_init(&feed)
}

/// Preparation can outlive the five-second response admission phase;
/// both native entry points share the fixed outer preparation deadline.
#[tokio::test]
async fn native_master_preparation_can_wait_six_seconds_for_exact_init() {
    let dir = crate::test_tempdir().expect("delayed native init");
    let fixture =
        HlsDeliveryFixture::publish_copy_actor_managed(dir.path(), "delayed-native-init").await;
    fixture.mark_started().await;
    let init_path = dir.path().join("init.mp4");
    let feed = plurx_core::testfixtures::pipe("h264");
    let init = parse_avc_init(&feed);
    // Copy response admission validates its first fragment as well as
    // init. Seed that fragment so this isolates delayed init preparation,
    // rather than waiting for a missing first-media authorization object.
    tokio::fs::write(dir.path().join("seg00000.m4s"), &feed[init.bytes.len()..])
        .await
        .expect("complete first AVC fragment");
    let writer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(6)).await;
        tokio::fs::write(init_path, init.bytes)
            .await
            .expect("delayed exact init");
    });
    let started = Instant::now();
    let deadline = started + Duration::from_secs(12);
    let query = || PlaylistQuery {
        native: Some(1),
        acquisition_start_ms: None,
        subtitle: None,
        diagnostic: None,
    };
    // Each request runs as its own heap-allocated task in production.
    // Joining both handler state machines inline on a 2 MiB debug test
    // thread overflows it, so box them the way a spawned task holds them.
    let (master, legacy) = tokio::join!(
        Box::pin(master_playlist_response_local_before(
            &fixture.state,
            "delayed-native-init",
            query(),
            deadline,
            deadline
        )),
        Box::pin(playlist_local_before(
            &fixture.state,
            "delayed-native-init",
            query(),
            deadline,
            deadline
        )),
    );
    assert_eq!(
        master.expect("master waits through preparation").status(),
        StatusCode::OK
    );
    assert_eq!(
        legacy
            .expect("legacy native bridge waits through preparation")
            .status(),
        StatusCode::OK
    );
    assert!(started.elapsed() >= Duration::from_secs(6));
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "no renewed outer deadline"
    );
    writer.await.expect("init writer");
}

#[tokio::test]
async fn actual_avc_init_binds_video_without_inventing_missing_audio_facts() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "avc-facts").await;
    fixture.make_segment_window_servable().await;
    let init = valid_avc_init();
    let expected = plurx_core::fmp4::avc_rfc6381_codec(&init)
        .expect("valid avcC")
        .expect("AVC codec");
    tokio::fs::write(dir.path().join("init.mp4"), &init.bytes)
        .await
        .expect("write init");
    let mut context = hls_context_with("avc1,mp4a.40.2", None);
    context.codec_facts = Some(crate::transcode::FrozenHlsCodecFacts::audio(
        None, true, false,
    ));
    let resolved = exact_hls_context(&fixture.state, "avc-facts", context.clone())
        .await
        .expect("unknown audio resolves without declaration");
    let unknown = serde_json::to_string(&resolved.codec_facts.expect("component facts"))
        .expect("serializable facts");
    assert!(
        unknown.contains("Unknown"),
        "audio stays unknown: {unknown}"
    );
    context.codec_facts = Some(crate::transcode::FrozenHlsCodecFacts::audio(
        None, false, false,
    ));
    let resolved = exact_hls_context(&fixture.state, "avc-facts", context)
        .await
        .expect("video-only init resolves");
    let facts = serde_json::to_string(&resolved.codec_facts.expect("component facts"))
        .expect("serializable facts");
    assert!(facts.contains("OutputInit"), "{facts}");
    assert!(
        facts.contains(&expected),
        "the init's actual codec is bound: {facts}"
    );
    assert!(facts.contains("Absent"), "{facts}");
}

#[tokio::test]
async fn an_fmp4_avc_session_normalises_its_codec_from_the_init() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "avc-init").await;
    fixture.make_segment_window_servable().await;
    let init = valid_avc_init();
    let expected = plurx_core::fmp4::avc_rfc6381_codec(&init)
        .expect("valid sample-entry layout")
        .expect("fixture carries avcC");
    tokio::fs::write(dir.path().join("init.mp4"), &init.bytes)
        .await
        .expect("AVC init");

    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "avc1.640034,mp4a.40.2".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let resolved = exact_hls_context(&fixture.state, "avc-init", context)
        .await
        .expect("valid AVC init is supported");

    assert_eq!(resolved.codecs, format!("{expected},mp4a.40.2"));
}

#[tokio::test]
async fn an_fmp4_avc_session_refuses_ambiguous_sample_descriptions() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "ambiguous-avc-init").await;
    fixture.make_segment_window_servable().await;
    let mut init = valid_avc_init();
    plurx_core::testfixtures::duplicate_avc_sample_entry(&mut init);
    plurx_core::testfixtures::replace_second_avc_triplet(&mut init, 0x4D, 0, 0x1F);
    tokio::fs::write(dir.path().join("init.mp4"), &init.bytes)
        .await
        .expect("ambiguous AVC init");
    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "avc1.640034,mp4a.40.2".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };

    let error = exact_hls_context(&fixture.state, "ambiguous-avc-init", context)
        .await
        .expect_err("ambiguous AVC identity must not be published");
    assert!(matches!(
        error,
        HlsInitInspectionError::Response {
            code: "hls_init_unsupported",
            ..
        }
    ));
}

#[tokio::test]
async fn an_mpegts_session_keeps_its_static_codec_string() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "mpegts-avc").await;
    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "avc1.640034,mp4a.40.2".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };

    let resolved = exact_hls_context_at(
        &fixture.state,
        "mpegts-avc",
        context.clone(),
        false,
        Instant::now() + RESPONSE_PUBLICATION_LIFECYCLE_BUDGET,
    )
    .await
    .expect("MPEG-TS needs no init inspection");

    assert_eq!(resolved, context);
}

/// A `dvcC` record laid out the way the reference episode I Profile 5 title's init
/// segment carries it: version 1.0, profile 5, level 6, RPU and BL
/// present, no enhancement layer, compatibility id 0.
fn dolby_vision_init(profile: u8, level: u8) -> Vec<u8> {
    let mut init = vec![0, 0, 0, 32];
    init.extend_from_slice(b"dvcC");
    init.extend_from_slice(&[
        1,
        0,
        (profile << 1) | (level >> 5),
        ((level & 0x1f) << 3) | 0b101,
        0,
    ]);
    init.extend_from_slice(&[0; 19]);
    init
}

fn valid_dolby_vision_init(profile: u8, level: u8) -> Vec<u8> {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let feed = plurx_core::testfixtures::pipe("clean-cra");
    let mut reader = FragmentReader::new();
    reader.push(&feed);
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("fixture init parses") else {
        panic!("the fixture opens with an init");
    };
    let record = plurx_core::fmp4::DolbyVisionRecord::new(profile, level, true, false, true, 0)
        .expect("a describable Dolby Vision record");
    assert!(
        plurx_core::fmp4::set_dolby_vision_record(&mut init, &record)
            .expect("insert Dolby Vision record")
    );
    init.bytes
}

fn valid_hevc_init() -> Vec<u8> {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let feed = plurx_core::testfixtures::pipe("clean-cra");
    let mut reader = FragmentReader::new();
    reader.push(&feed);
    let Some(Unit::Init(init)) = reader.next_unit().expect("fixture init parses") else {
        panic!("the fixture opens with an init");
    };
    init.bytes
}

#[test]
fn dolby_vision_codec_is_read_from_its_own_configuration_record() {
    let init = dolby_vision_init(5, 6);
    assert_eq!(
        dolby_vision_codec_from_init(&init, "dvh1").as_deref(),
        Some("dvh1.05.06")
    );
    assert_eq!(
        dolby_vision_codec_from_init(&init, "dvhe").as_deref(),
        Some("dvhe.05.06")
    );
    // Profile 8 level 10 exercises the level's high bit, which lives in
    // the profile's byte.
    assert_eq!(
        dolby_vision_codec_from_init(&dolby_vision_init(8, 10), "dvh1").as_deref(),
        Some("dvh1.08.10")
    );
    assert_eq!(
        dolby_vision_codec_from_init(&dolby_vision_init(7, 33), "dvh1").as_deref(),
        Some("dvh1.07.33")
    );
    // Truncated, absent and empty records decline rather than guess.
    assert!(dolby_vision_codec_from_init(&init[..16], "dvh1").is_none());
    assert!(dolby_vision_codec_from_init(b"nothing here at all", "dvh1").is_none());
    assert!(dolby_vision_codec_from_init(&dolby_vision_init(0, 6), "dvh1").is_none());
    assert!(dolby_vision_codec_from_init(&dolby_vision_init(5, 0), "dvh1").is_none());
}

/// The regression this milestone exists for. A preserved Profile 5 init
/// carries `dvh1` + `hvcC` + `dvcC`; reading the tier out of `hvcC` and
/// publishing `dvh1.2.4.L150.90` is what AVPlayer refused with CoreMedia
/// -15517 while the same session's CODECS-free media playlist played.
#[tokio::test]
async fn a_preserved_dolby_vision_master_keeps_its_dolby_vision_identifier() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "dv").await;
    fixture.make_segment_window_servable().await;
    let init = valid_dolby_vision_init(5, 6);
    tokio::fs::write(dir.path().join("init.mp4"), &init)
        .await
        .expect("dolby vision init");

    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "dvh1.05.06,ec-3".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let resolved = exact_hls_context(&fixture.state, "dv", context)
        .await
        .expect("the valid Dolby Vision init is supported");
    assert_eq!(
        resolved.codecs, "dvh1.05.06,ec-3",
        "a Dolby Vision master must not be rewritten into HEVC shape"
    );
}

/// The same probe also heals the other half of the failure: when the
/// library row carried no DOVI side data, `copied_hls_codecs` advertises a
/// bare `dvh1`, which the code's own comment calls fatal during asset
/// preparation. The init knows the answer.
#[tokio::test]
async fn a_bare_dolby_vision_declaration_is_completed_from_the_init() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "dv-bare").await;
    fixture.make_segment_window_servable().await;
    tokio::fs::write(dir.path().join("init.mp4"), valid_dolby_vision_init(5, 6))
        .await
        .expect("dolby vision init");

    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "dvh1,ec-3".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let resolved = exact_hls_context(&fixture.state, "dv-bare", context)
        .await
        .expect("the valid Dolby Vision init is supported");
    assert_eq!(resolved.codecs, "dvh1.05.06,ec-3");
}

/// A Dolby Vision declaration without its required configuration record
/// is invalid rather than an invitation to advertise scanner guesses.
#[tokio::test]
async fn web_hls_startup_dolby_init_without_configuration_is_invalid() {
    let dir = crate::test_tempdir().expect("segment directory");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "dv-nodvcc").await;
    fixture.make_segment_window_servable().await;
    let init = valid_hevc_init();
    tokio::fs::write(dir.path().join("init.mp4"), &init)
        .await
        .expect("init without dvcC");

    let context = crate::transcode::HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 1,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "dvh1.05.06,ec-3".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let resolved = exact_hls_context(&fixture.state, "dv-nodvcc", context).await;
    assert!(matches!(
        resolved,
        Err(HlsInitInspectionError::Response {
            code: "hls_init_invalid",
            ..
        })
    ));
}

#[test]
fn a_profile_5_master_declares_dolby_vision_without_a_supplemental_codec() {
    let file = hls_file(vec![]);
    let profile5 = hls_context("dvh1.05.06,ec-3", None);
    let master = master_playlist(&file, None, &profile5);

    // Profile 5 has no compatible base layer to declare, so the master
    // stays at version 7 — SUPPLEMENTAL-CODECS would drag it to 10, which
    // this code already documents as rejection-prone.
    assert!(master.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n"));
    assert!(master.contains("VIDEO-RANGE=PQ"));
    assert!(master.contains("CODECS=\"dvh1.05.06,ec-3\""));
    assert!(!master.contains("SUPPLEMENTAL-CODECS"));
}

/// Who gets the accessibility tag: the muxer's answer first, the track's
/// name only as a fallback. The fallback is not decoration — files
/// probed before plurx read the disposition carry `false` for it, and
/// re-probing is a manual scan, so the naming convention is still the
/// only signal an existing library has.
#[test]
fn sdh_renditions_are_tagged_from_the_disposition_before_the_title() {
    let accessibility = "CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,public.accessibility.describes-music-and-sound\"";
    let flagged = SubtitleStream {
        hearing_impaired: true,
        ..sub("subrip", "eng", "English", false, false)
    };
    assert!(subtitle_characteristics(&flagged).is_some());

    let file = hls_file(vec![
        flagged,
        sub("subrip", "eng", "English SDH", false, false),
        sub("subrip", "eng", "Regular", false, false),
    ]);
    let master = master_playlist(&file, None, &sdr_context());
    assert_eq!(
        master.matches(accessibility).count(),
        2,
        "the flagged track and the named one, and only those: {master}"
    );
    let line = |name: &str| {
        master
            .lines()
            .find(|line| line.contains(&format!("NAME=\"{name}\"")))
            .unwrap_or_else(|| panic!("no rendition named {name} in {master}"))
    };
    assert!(
        line("English · English").contains(accessibility),
        "the disposition tags a track its title says nothing about"
    );
    assert!(line("English · English SDH").contains(accessibility));
    assert!(!line("English · Regular").contains(accessibility));

    // A track with no title at all is not an accessibility track by
    // default — silence is not a claim.
    let untitled = SubtitleStream {
        title: None,
        ..sub("subrip", "eng", "", false, false)
    };
    assert_eq!(subtitle_characteristics(&untitled), None);
}

#[test]
fn duplicate_manual_renditions_do_not_violate_hls_autoselect_uniqueness() {
    let file = hls_file(vec![
        sub("subrip", "eng", "Regular", false, false),
        sub("webvtt", "eng", "Alternate", false, false),
    ]);
    let master = master_playlist(&file, None, &sdr_context());
    assert!(!master.contains("CODECS="));
    assert_eq!(master.matches("AUTOSELECT=NO").count(), 2);

    let selected = master_playlist(&file, Some(1), &sdr_context());
    assert!(selected
        .contains("NAME=\"English · Alternate\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES"));
}

#[test]
fn bitmap_and_styled_subtitles_stay_out_of_native_renditions() {
    let file = hls_file(vec![
        sub("subrip", "eng", "Regular", false, false),
        sub("hdmv_pgs_subtitle", "eng", "PGS", false, false),
        sub("dvd_subtitle", "eng", "VobSub", false, false),
        sub("ass", "eng", "Styled Signs", false, false),
        sub("ssa", "eng", "Styled Dialogue", false, false),
        // The MP4 case, and the common one: every WEB-DL carries these.
        // `SubTrackDto.text` says true of them (they do have text to
        // extract), which is exactly why `native` exists — the master
        // must not carry a rendition this path cannot slice.
        sub("mov_text", "eng", "MP4 Timed Text", false, false),
    ]);
    let master = master_playlist(&file, None, &sdr_context());
    assert!(master.contains("subs/0/index.m3u8"));
    for index in 1..=5 {
        assert!(!master.contains(&format!("subs/{index}/index.m3u8")));
    }
}

#[test]
fn subtitle_playlist_and_vtt_mirror_video_segments_at_resume_timeline() {
    let video = b"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.000000,\nseg00000.m4s\n#EXTINF:6.000000,\nseg00001.m4s\n";
    let playlist = subtitle_media_playlist(video);
    assert!(playlist.contains("#EXT-X-TARGETDURATION:6"));
    assert!(playlist.contains("#EXT-X-PLAYLIST-TYPE:EVENT"));
    assert!(playlist.contains("#EXTINF:4.000000,\nseg00000.vtt"));
    assert!(playlist.contains("#EXTINF:6.000000,\nseg00001.vtt"));
    assert!(!playlist.contains("#EXT-X-ENDLIST"));

    let sliding = subtitle_media_playlist(
        b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:2\n#EXTINF:6.0,\nseg00002.m4s\n",
    );
    assert!(sliding.contains("#EXT-X-MEDIA-SEQUENCE:2"), "{sliding}");
    assert!(sliding.contains("seg00002.vtt"), "{sliding}");
    assert!(
        !sliding.contains("#EXT-X-PLAYLIST-TYPE:EVENT"),
        "the subtitle rendition mirrors the video's sliding shape: {sliding}"
    );

    let source = b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\npast\n\ncue-id\n00:00:09.000 --> 00:00:11.000 align:start\ncrossing\n\n00:00:15.250 --> 00:00:16.500\nfuture\n";
    let first = String::from_utf8(slice_webvtt(source, 10.0, 0.0, 4.0, 0)).expect("utf8");
    assert!(first.contains("X-TIMESTAMP-MAP=MPEGTS:0,LOCAL:00:00:00.000"));
    assert!(!first.contains("past"));
    assert!(first.contains("00:00:00.000 --> 00:00:01.000 align:start"));
    assert!(!first.contains("future"));

    let second = String::from_utf8(slice_webvtt(source, 10.0, 4.0, 10.0, 0)).expect("utf8");
    assert!(second.contains("X-TIMESTAMP-MAP=MPEGTS:360000,LOCAL:00:00:04.000"));
    assert!(!second.contains("crossing"));
    assert!(second.contains("00:00:05.250 --> 00:00:06.500"));

    // A copy from the film's start has film zero ten seconds into its media.
    let mut context = sdr_context();
    context.film_zero_seconds = 10;
    let placed =
        String::from_utf8(session_webvtt(&context, None, source, 0.0, 4.0)).expect("utf8");
    assert!(placed.contains("X-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000"));
    assert!(placed.contains("00:00:01.000 --> 00:00:02.000"));

    // A local copy range keeps the source's clock, whatever the muxer's zero.
    let ranged = String::from_utf8(session_webvtt(&context, Some(540_000), source, 0.0, 4.0))
        .expect("utf8");
    assert!(ranged.contains("X-TIMESTAMP-MAP=MPEGTS:540000,LOCAL:00:00:00.000"));

    let finished = subtitle_media_playlist(
            b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:4.0,\nseg00000.m4s\n#EXT-X-ENDLIST\n",
        );
    assert!(finished.ends_with("seg00000.vtt\n#EXT-X-ENDLIST\n"));
}

#[test]
fn forced_detection_reads_words_not_substrings() {
    // The contract case: disposition says nothing, the title says Forced.
    assert!(track_is_forced(&sub(
        "subrip", "ita", "Forced", false, false
    )));
    assert!(track_is_forced(&sub(
        "subrip",
        "eng",
        "English (Forced)",
        false,
        false
    )));
    assert!(track_is_forced(&sub(
        "subrip",
        "eng",
        "forced signs",
        false,
        false
    )));
    // Disposition alone is still enough.
    assert!(track_is_forced(&sub(
        "subrip", "eng", "Regular", false, true
    )));

    // The bug: a substring test hid these tracks from Apple's subtitle
    // menu entirely, because a forced rendition is only offered when the
    // presentation language matches.
    assert!(!track_is_forced(&sub(
        "subrip",
        "eng",
        "Non-Forced",
        false,
        false
    )));
    assert!(!track_is_forced(&sub(
        "subrip",
        "eng",
        "non forced",
        false,
        false
    )));
    assert!(!track_is_forced(&sub(
        "subrip",
        "eng",
        "Not Forced",
        false,
        false
    )));
    assert!(!track_is_forced(&sub(
        "subrip", "eng", "Unforced", false, false
    )));
    assert!(!track_is_forced(&sub(
        "subrip",
        "eng",
        "Reinforced Audio",
        false,
        false
    )));
}

#[test]
fn language_tags_come_from_the_shared_alias_table() {
    // The ten this module used to know.
    assert_eq!(language_tag(Some("eng")), "en");
    assert_eq!(language_tag(Some("zho")), "zh");
    // And the ones it did not, which used to reach AVPlayer as
    // non-BCP-47 codes no viewer preference could ever match.
    assert_eq!(language_tag(Some("dut")), "nl");
    assert_eq!(language_tag(Some("cze")), "cs");
    assert_eq!(language_tag(Some("gre")), "el");
    assert_eq!(language_tag(Some("rum")), "ro");
    assert_eq!(language_name(Some("cze")), "Czech");
    // Unknown stays unknown rather than becoming a guess.
    assert_eq!(language_tag(Some("xyz")), "xyz");
    assert_eq!(language_tag(None), "und");
}

#[test]
fn rendition_names_are_unique_within_the_group() {
    // Two untitled English tracks: RFC 8216 §4.3.4.1 makes NAME
    // MUST-unique, and the client resolves options by name — so a
    // duplicate is the client picking the wrong track, not a wart.
    let file = hls_file(vec![
        SubtitleStream {
            index: 0,
            codec: "subrip".into(),
            language: Some("eng".into()),
            title: None,
            default: false,
            forced: false,
            hearing_impaired: false,
        },
        SubtitleStream {
            index: 1,
            codec: "subrip".into(),
            language: Some("eng".into()),
            title: None,
            default: false,
            forced: false,
            hearing_impaired: false,
        },
    ]);
    let master = master_playlist_with(&file, None, &sdr_context(), MasterRungs::default());
    assert_eq!(master.matches("NAME=\"English\"").count(), 1, "{master}");
    assert!(master.contains("NAME=\"English (2)\""), "{master}");
}

fn file_with_stored_ai_rendition() -> MediaFile {
    use plurx_core::domain::{DownloadedSubtitle, SubtitleTextTranslation};

    let mut file = hls_file(vec![
        sub("subrip", "eng", "English", false, false),
        sub("subrip", "eng", "English (2)", false, false),
        sub("webvtt", "en", "English · translated from de", false, false),
    ]);
    for (index, track) in file.subtitle_streams.iter_mut().enumerate() {
        track.index = index as i64;
    }
    file.downloaded_subtitles.push(DownloadedSubtitle {
        source_size: file.size,
        source_mtime: file.mtime,
        provider_file_id: 0,
        transcription: None,
        text_translation: Some(SubtitleTextTranslation {
            artifact_key: "a".repeat(64),
            subtitle_index: 2,
            input_sha256: "b".repeat(64),
            source_language: "de".into(),
            target_language: "en".into(),
            model_id: "opus-mt-mul-en".into(),
            model_sha256: "c".repeat(64),
            adapter_contract: "candle-marian-0.11-v1".into(),
            engine_sha256: "d".repeat(64),
            generated_at_ms: 1_000,
        }),
        language: "en".into(),
        title: "English · translated from de".into(),
        hearing_impaired: false,
        forced: false,
        vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nCaption\n".into(),
    });
    file
}

#[test]
fn stored_ai_rendition_uses_the_playback_catalog_title() {
    let file = file_with_stored_ai_rendition();
    assert_eq!(playback_subtitle_title(&file, 2), Some("English"));

    let master = master_playlist_with(&file, Some(2), &sdr_context(), MasterRungs::default());
    let stored = master
        .lines()
        .find(|line| line.contains("URI=\"subs/2/index.m3u8?track_id="))
        .expect("stored AI rendition");
    assert!(
        stored.contains("NAME=\"English · English (3)\""),
        "{stored}"
    );
    assert!(!stored.contains("translated from"), "{stored}");
}

#[test]
fn prepared_subtitle_master_resolves_reordered_ids_and_refuses_missing_tracks() {
    let mut successor = file_with_stored_ai_rendition();
    let captured = PreparedSubtitleCatalog::capture(&successor).expect("predecessor catalog");
    let mut another = successor.downloaded_subtitles[0].clone();
    another
        .text_translation
        .as_mut()
        .expect("translation metadata for the reordered track")
        .artifact_key = "f".repeat(64);
    successor.downloaded_subtitles.insert(0, another);
    successor
        .subtitle_streams
        .insert(2, successor.subtitle_streams[2].clone());

    let media = captured
        .media(&successor)
        .expect("the selected stable ID still exists");
    let selected = media
        .lines()
        .find(|line| line.contains("English · English (3)"))
        .expect("selected English rendition in the restored catalog");
    assert!(selected.contains(&format!(
        "URI=\"subs/2/prepared.m3u8?track_id={}\"",
        "a".repeat(64)
    )));
    assert_eq!(captured.file_index(&successor, 2), Some(3));
    assert!(
        !media.contains("URI=\"subs/3/prepared.m3u8"),
        "unselected duplicate title"
    );
    assert!(selected.contains("DEFAULT=NO"));
    successor.hdr = Some("dolby_vision".into());
    let context = hls_context("hev1.2.4.L120,ec-3", Some("dvh1.08.10/db1p"));
    let master = prepared_subtitle_master(&successor, &context, &media, Some(1125));
    assert!(master.contains("VIDEO-RANGE=PQ"));
    assert!(master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.10/db1p\""));
    assert!(master.ends_with("prepared-video.m3u8?acquisition_start_ms=1125\n"));
    successor.mtime += 1;
    assert!(captured.media(&successor).is_none());
    successor.mtime -= 1;
    successor.downloaded_subtitles.pop();
    successor.subtitle_streams.pop();
    assert!(
        captured.media(&successor).is_none(),
        "same-language track cannot replace a missing ID"
    );
}

#[test]
fn rendition_attributes_survive_hostile_titles() {
    // A quoted-string attribute has no escape, so a quote, a comma or a
    // line break in a title is not a formatting problem — it is a
    // playlist that no longer parses.
    let file = hls_file(vec![sub(
        "subrip",
        "eng",
        "The \"Good\" One, v2\r\nsecond line",
        false,
        false,
    )]);
    let master = master_playlist_with(&file, None, &sdr_context(), MasterRungs::default());
    let line = master
        .lines()
        .find(|line| line.starts_with("#EXT-X-MEDIA:"))
        .expect("a rendition line");
    assert_eq!(
        line.matches('"').count() % 2,
        0,
        "unbalanced quotes: {line}"
    );
    assert!(!line.contains("\"Good\""), "{line}");
    assert!(line.contains("URI=\"subs/0/index.m3u8\""), "{line}");
    assert_eq!(
        master
            .lines()
            .filter(|l| l.starts_with("#EXT-X-MEDIA:"))
            .count(),
        1
    );
}

#[test]
fn the_master_says_it_has_no_captions_and_its_one_rung_stays_inert() {
    let file = hls_file(vec![
        sub("subrip", "ita", "Forced", false, true),
        sub("subrip", "ita", "Forced Signs", false, true),
    ]);

    // Default: the shape that plays on the device today. Two forced
    // tracks share a language, so RFC 8216's uniqueness rule keeps them
    // manually selectable.
    let shipped = master_playlist_with(&file, None, &sdr_context(), MasterRungs::default());
    // No longer a rung. A variant with no caption track must say so, and
    // a phantom CEA-608 option in the text group shifts every rendition
    // ordinal beneath it — which is how a client asking for "the first
    // subtitle rendition" gets the second one.
    assert!(
        shipped.contains(
            "#EXT-X-STREAM-INF:BANDWIDTH=40000000,AVERAGE-BANDWIDTH=40000000,\
                 RESOLUTION=3840x2160,FRAME-RATE=23.976,CLOSED-CAPTIONS=NONE,\
                 SUBTITLES=\"subs\""
        ),
        "{shipped}"
    );
    assert_eq!(shipped.matches("AUTOSELECT=NO").count(), 2, "{shipped}");
    assert!(!shipped.contains("CODECS="), "{shipped}");

    // The remaining rung, alone: it changes the renditions and leaves the
    // variant line's caption attribute exactly where it now always is.
    let forced = master_playlist_with(
        &file,
        None,
        &sdr_context(),
        MasterRungs {
            forced_autoselect: true,
        },
    );
    assert_eq!(
        forced.matches("CLOSED-CAPTIONS=NONE").count(),
        1,
        "{forced}"
    );
    assert_eq!(forced.matches("AUTOSELECT=YES").count(), 2, "{forced}");
}

#[test]
fn a_cue_spanning_a_segment_boundary_keeps_its_authored_end() {
    // 6 s windows; the cue runs 5.0 → 8.0, straddling the boundary.
    let source = b"WEBVTT\n\nspan\n00:00:05.000 --> 00:00:08.000\ncrossing\n";
    let first = String::from_utf8(slice_webvtt(source, 0.0, 0.0, 6.0, 0)).expect("utf8");
    let second = String::from_utf8(slice_webvtt(source, 0.0, 6.0, 12.0, 0)).expect("utf8");

    // It appears in both windows it intersects...
    assert!(first.contains("crossing"), "{first}");
    assert!(second.contains("crossing"), "{second}");
    // ...and the copy in the first window runs to its AUTHORED end rather
    // than being cut off at the boundary. Clipping it there is what tore
    // a line of dialogue in half and flickered at every 6 s seam.
    assert!(first.contains("00:00:05.000 --> 00:00:08.000"), "{first}");
    // The trailing copy is the same cue, not one that starts at the window
    // edge: a player draws copies that differ as separate captions.
    assert!(second.contains("00:00:05.000 --> 00:00:08.000"), "{second}");
    assert!(second.contains("span"), "{second}");
}

#[test]
fn cue_shifting_is_relative_to_the_media_origin_not_the_request() {
    // The P0-2 shape, as the slicer sees it: a copy session asked to
    // start at 12.3 s whose media actually begins at the 10 s keyframe.
    // A cue authored at 14.0 s belongs 4.0 s into the session, not 1.7.
    let source = b"WEBVTT\n\n00:00:14.000 --> 00:00:16.000\nline\n";
    let correct = String::from_utf8(slice_webvtt(source, 10.0, 0.0, 6.0, 0)).expect("utf8");
    assert!(
        correct.contains("00:00:04.000 --> 00:00:06.000"),
        "{correct}"
    );

    let by_request = String::from_utf8(slice_webvtt(source, 12.3, 0.0, 6.0, 0)).expect("utf8");
    assert!(by_request.contains("00:00:01.700"), "{by_request}");
    assert!(
        !by_request.contains("00:00:04.000 -->"),
        "shifting by the request leads the picture by the seek's distance from its keyframe"
    );
}

/// The route group's shipped shape (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8,
/// Decision D-M8-J): a state built by the production constructor holds
/// the unfilled slot, so every point reads the no-op, a release runs
/// through its three points to a durable End, and an admitted preparation
/// candidate takes the priming path (see
/// `shipped_shape_primes_an_admitted_candidate`).
#[tokio::test]
async fn hls_route_shipped_shape() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    let root = crate::test_tempdir().expect("shipped state root");
    let state = crate::state::AppState::new_unhooked(
        "test".into(),
        Arc::clone(&fixture.store),
        crate::state::Dirs {
            artwork: root.path().join("artwork"),
            transcode: root.path().join("transcode"),
            cache: root.path().join("cache"),
            subs: root.path().join("subs"),
            runtime_cache: root.path().join("runtime"),
            renditions: root.path().join("renditions"),
        },
        "shipped-node".into(),
        plurx_core::transcode::EncoderCaps::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    let hooks = state.hls_route_hooks.get();
    let installed: &dyn std::any::Any = hooks;
    assert!(
        installed.is::<NoopHlsRouteHooks>(),
        "the production constructor leaves the route group on the no-op hooks"
    );
    let waker = futures_util::task::noop_waker();
    let mut context = std::task::Context::from_waker(&waker);
    for (point, mut hook) in [
        (
            "after_create_ask_recorded",
            hooks.after_create_ask_recorded(),
        ),
        ("before_dispatch_answer", hooks.before_dispatch_answer("p")),
        (
            "before_preparation_settlement",
            hooks.before_preparation_settlement("i"),
        ),
        (
            "before_preparation_planning",
            hooks.before_preparation_planning("p"),
        ),
        (
            "before_preparation_registered",
            hooks.before_preparation_registered("p"),
        ),
        (
            "after_release_fence_closed",
            hooks.after_release_fence_closed(&session_id),
        ),
        (
            "after_release_tombstoned",
            hooks.after_release_tombstoned(&session_id),
        ),
        (
            "after_link_source_validated",
            hooks.after_link_source_validated(),
        ),
        (
            "after_staged_link_route_read",
            hooks.after_staged_link_route_read(),
        ),
    ] {
        assert!(
            hook.as_mut().poll(&mut context).is_ready(),
            "the production {point} point is ready at its first poll"
        );
    }
    assert!(!hooks.staged_read_fault("i"));
    assert!(!hooks.preparation_settlement_fault("i"));
    assert!(!hooks.refuses_preparation_planning("p"));
    assert!(!hooks.release_commit_unknown(&session_id));
    assert!(
        hooks.primes_prepared_successor(),
        "production stages and primes every admitted successor"
    );

    let user = fixture
        .store
        .create_user("shipped-release", "hash", false)
        .await
        .expect("release user");
    let route = activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "shipped-release".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: state.node_id.clone(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;
    let settlement = match state
        .media_sessions
        .begin_release_reconciliation(&session_id)
        .await
    {
        ReleaseAdmission::Won(settlement) => settlement,
        ReleaseAdmission::Joined(_) | ReleaseAdmission::Full => panic!("first release wins"),
    };
    let released = tokio::time::timeout(
        Duration::from_secs(10),
        release_session(
            state.clone(),
            session_id.clone(),
            settlement,
            crate::vodserve::Terminal::Deleted,
            "released by client",
        ),
    )
    .await
    .expect("the production release points do not hold the release");
    assert_eq!(released, StatusCode::NO_CONTENT);
    assert!(
        fixture
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("pointer after release")
            .is_none(),
        "the release reached its durable End"
    );

    shipped_shape_primes_an_admitted_candidate().await;
}

/// The production priming arm of `process_preparation_candidate`, driven
/// on a state built by the production constructor: an admitted candidate
/// stages **and primes** its successor.
///
/// Only the priming path reaches the registration point, so the test
/// holds a pause there. Arming it installs the test hooks, which must keep
/// answering priming as the no-op did. While the successor is held, the
/// candidate is superseded, so after registration it tears itself down
/// and no encoder is launched. A production that never primed stages the
/// row only, never reaches the point, and fails at `reached`.
async fn shipped_shape_primes_an_admitted_candidate() {
    let dir = crate::test_tempdir().expect("priming state dir");
    let playback_id = unique_playback_id("shipped-priming");
    let session_id = uuid::Uuid::new_v4().to_string();
    let (fixture, session_id, route) = staging_route_on(
        HlsDeliveryFixture::publish_unhooked(dir.path(), &session_id).await,
        session_id,
        &playback_id,
    )
    .await;
    let installed: &dyn std::any::Any = fixture.state.hls_route_hooks.get();
    assert!(
        installed.is::<NoopHlsRouteHooks>(),
        "the production constructor leaves the route group on the no-op hooks"
    );
    let registered = pause_before_preparation_registered(&fixture.state, &playback_id);
    let rearmed: &dyn std::any::Any = fixture.state.hls_route_hooks.get();
    assert!(
        rearmed.is::<HlsRouteTestHooks>(),
        "arming a point installs the test hooks"
    );
    assert!(
        fixture
            .state
            .hls_route_hooks
            .get()
            .primes_prepared_successor(),
        "arming a point on a production-built state keeps its candidates priming"
    );

    // The admitted transition `an_admitted_preparation_candidate_reaches_the_ledger`
    // drives: a 2160p copy being delivered, and the viewer asks for 1080p.
    let source = staging_source(&fixture).await;
    let mut recipe = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        playback_id: playback_id.clone(),
        ..staged_candidate_request()
    };
    recipe.file_id = source.id;
    recipe.kind = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let delivered = crate::transcode::effective_selection_from_request(&recipe, 2160, None);
    let selection = crate::playback_control::ClientSelection {
        quality: crate::playback_control::QualitySelection::Manual { height: 1080 },
        audio_track: None,
        subtitle: crate::playback_control::SubtitleSelection {
            mode: crate::playback_control::SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
        codec: crate::playback_control::CodecPolicy::Auto,
        dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
    };
    let digest = selection.desired().digest();
    let candidate = tokio::spawn(process_preparation_candidate(
        fixture.state.clone(),
        PendingCandidateGuard::begin(&playback_id, &digest),
        PreparationCandidateInputs {
            accepted_observation: None,
            session_id: session_id.clone(),
            route: route.clone(),
            recipe: RemoteStartRequest {
                retained_output: None,
                retained_output_receiver: None,
                candidate_catalog: None,
                candidate_id: None,
                presentation_target: None,
                decoder_caps: None,
                protocol_version: crate::media_pool::PROTOCOL_VERSION,
                incarnation_id: route.incarnation_id.clone(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: route
                        .principal
                        .local_user_id()
                        .expect("local test principal"),
                },
                source_size: 0,
                source_mtime: 0,
                typeless_playlist: false,
                library_channel: None,
                request: recipe,
            },
            planning_caps: None,
            planning_overrides: None,
            selection,
            observed_download_bps: Some(100_000_000),
            delivered,
            delivered_bps: Some(10_000_000),
            capabilities: Some(crate::playback_control::DynamicCapabilities {
                presentation_target: None,
                decoder_caps: None,
                platform: crate::playback_control::ClientPlatform::Apple,
                max_height: 2160,
                codecs: vec![crate::playback_control::CodecPolicy::H264],
                dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
                dual_player_preparation: true,
            }),
            platform: crate::playback_control::ClientPlatform::Apple,
            purpose: PreparationPurpose::SelectionChange,
            accepted_film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
        },
    ));
    let held = registered.reached().await;
    assert!(
        fixture
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read at the registration point")
            .is_none(),
        "the priming path reserves after it registers, so nothing is staged yet"
    );
    cancel_preparations_for_superseded_predecessor(&playback_id, None);
    held.release();
    tokio::time::timeout(Duration::from_secs(10), candidate)
        .await
        .expect("the superseded candidate finishes")
        .expect("candidate task");
    assert!(
        !has_active_preparation_for_ask(&playback_id, &digest),
        "the superseded successor is not left registered and priming"
    );

    // The test constructor's state is the other side: its candidates
    // stage without priming until a test turns priming on.
    let hooked = crate::test_state::new(
        "test".into(),
        Arc::clone(&fixture.store),
        crate::state::Dirs {
            artwork: dir.path().join("hooked-artwork"),
            transcode: dir.path().join("hooked-transcode"),
            cache: dir.path().join("hooked-cache"),
            subs: dir.path().join("hooked-subs"),
            runtime_cache: dir.path().join("hooked-runtime"),
            renditions: dir.path().join("hooked-renditions"),
        },
        "hooked-node".into(),
        plurx_core::transcode::EncoderCaps::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    assert!(!hooked.hls_route_hooks.get().primes_prepared_successor());
    prime_prepared_successors(&hooked, true);
    assert!(hooked.hls_route_hooks.get().primes_prepared_successor());
}

/// `before_dispatch_answer` sits after the dispatch and before the
/// exchange reads the pending map: an exchange that dispatches nothing,
/// held at the point while a candidate for its own ask appears, answers
/// `staging` from the map it reads after the point.
#[tokio::test]
async fn dispatch_answer_point_precedes_the_pending_map_read() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-answer-point");
    let (fixture, _session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    let request = preparing_control_request(&route);
    let pause = pause_before_dispatch_answer(&fixture.state, &playback_id);
    let exchange = tokio::spawn({
        let fixture_state = fixture.state.clone();
        let route = route.clone();
        let request = request.clone();
        async move { control_local_inner(&fixture_state, &route, request, unix_ms() + 4_000).await }
    });
    let held = pause.reached().await;
    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "the opening ask dispatches nothing"
    );
    let planted = PendingCandidateGuard::begin(&playback_id, &request.selection.desired().digest());
    held.release();
    let (status, body) = control_body(
        tokio::time::timeout(Duration::from_secs(10), exchange)
            .await
            .expect("the exchange finishes once released")
            .expect("exchange task"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        preparation_state(&body),
        "staging",
        "the answer reads the pending map after the point"
    );
    drop(planted);
}

/// `before_preparation_settlement` sits below the settlement's retry
/// deadline: a settlement delayed there past its whole retry budget
/// expires without committing, as one behind a Store that slow would.
#[tokio::test]
async fn a_settlement_delayed_past_its_retry_budget_expires_uncommitted() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();
    tokio::time::sleep(Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        committed_media_origin_ms: prepare_body["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    delay_next_preparation_settlement(
        &fixture.state,
        &route.incarnation_id,
        PREPARATION_SETTLEMENT_RETRY_BUDGET + Duration::from_millis(200),
    );
    let (failed_status, _) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(500),
        )
        .await,
    )
    .await;
    assert_eq!(failed_status, StatusCode::SERVICE_UNAVAILABLE);
    tokio::time::sleep(PREPARATION_SETTLEMENT_RETRY_BUDGET + Duration::from_secs(1)).await;
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("pointer after the expired settlement")
            .expect("the predecessor stays current")
            .incarnation_id,
        route.incarnation_id,
        "the delay spent the retry budget, so the settlement expired uncommitted"
    );
}

/// `after_release_fence_closed` sits between the publication fence and the
/// durable End: a release held there has closed the session's publication
/// fence, and its durable route is still live.
#[tokio::test]
async fn release_fence_point_sits_between_the_fence_and_the_durable_end() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "release-fence-unrelated").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let _owner = install_vod_http_session(&fixture, dir.path(), &session_id).await;
    let user = fixture
        .store
        .create_user("release-fence", "hash", false)
        .await
        .expect("release fence user");
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "release-fence".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;
    assert!(
        !fixture
            .state
            .transcode
            .session_publication_fenced_for_test(&session_id),
        "no release has fenced the session yet"
    );

    let pause = pause_release_after_fence(&fixture.state, &session_id);
    let deletion = tokio::spawn({
        let state = fixture.state.clone();
        let session_id = session_id.clone();
        async move { delete(State(state), AxPath(session_id)).await }
    });
    let held = pause.reached().await;
    assert!(
        fixture
            .state
            .transcode
            .session_publication_fenced_for_test(&session_id),
        "the publication fence is closed before the point"
    );
    assert_eq!(
        fixture
            .store
            .media_session_route(&session_id)
            .await
            .expect("route read")
            .expect("the durable route")
            .state,
        "active",
        "the durable End runs after the point"
    );
    held.release();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), deletion)
            .await
            .expect("the release finishes once released")
            .expect("delete task"),
        StatusCode::NO_CONTENT
    );
}

/// `after_release_tombstoned` sits between the durable End's proof and the
/// exact remote owner's terminal projection: a release held there has armed
/// the ended row's projection and has not yet tried the owner, which is
/// unreachable here, so the release is deferred only after the point.
#[tokio::test]
async fn release_tombstone_point_sits_between_the_durable_proof_and_the_remote_owner() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "release-tombstone-unrelated").await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let user = fixture
        .store
        .create_user("release-tombstone", "hash", false)
        .await
        .expect("release tombstone user");
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "release-tombstone".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "remote-owner-node".to_owned(),
            lease_expires_at_ms: unix_ms() + 60_000,
            recipe_json: "{}".to_owned(),
            response_json: "{}".to_owned(),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: unix_ms(),
        },
    )
    .await;
    let pause = pause_release_after_tombstone(&fixture.state, &session_id);
    let settlement = match fixture
        .state
        .media_sessions
        .begin_release_reconciliation(&session_id)
        .await
    {
        ReleaseAdmission::Won(settlement) => settlement,
        ReleaseAdmission::Joined(_) | ReleaseAdmission::Full => panic!("first release wins"),
    };
    let release = tokio::spawn({
        let state = fixture.state.clone();
        let session_id = session_id.clone();
        async move {
            release_session(
                state,
                session_id,
                settlement,
                crate::vodserve::Terminal::Deleted,
                "released by client",
            )
            .await
        }
    });
    let held = pause.reached().await;
    let ended = fixture
        .store
        .media_session_route(&session_id)
        .await
        .expect("route read")
        .expect("the ended row");
    assert_eq!(ended.state, "ended");
    assert_ne!(
        ended.publication_ready_at_ms, MEDIA_SESSION_PUBLICATION_BLOCKED,
        "the durable End's terminal projection is armed before the point"
    );
    assert!(
        !fixture
            .state
            .transcode
            .session_publication_fenced_for_test(&session_id),
        "the durable tombstone is projected locally before the point"
    );
    assert!(!release.is_finished(), "the release is held at the point");
    held.release();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(60), release)
            .await
            .expect("the release finishes once released")
            .expect("release task"),
        StatusCode::SERVICE_UNAVAILABLE,
        "the unreachable remote owner is tried after the point, and the release deferred"
    );
}
#[tokio::test]
async fn a05_prepared_http_observation_is_optional_auth_not_capability_authority() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("a05-optional-observation-auth");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let request = preparing_control_request(&route);
    let mut headers = HeaderMap::new();
    headers.insert(
        "X-Plurx-Link-Receipt",
        uuid::Uuid::new_v4()
            .to_string()
            .parse()
            .expect("A05 prepared fixture"),
    );
    headers.insert(
        "authorization",
        "Bearer invalid-observation-token"
            .parse()
            .expect("A05 prepared fixture"),
    );
    let remote = Some("192.0.2.8:12345".parse().expect("A05 prepared fixture"));
    assert!(super::prepared_link::authenticate(
        &fixture.state,
        &headers,
        remote,
        std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE
    )
    .await
    .is_none());
    let response = super::control::control(
        State(fixture.state.clone()),
        AxPath(session),
        headers.clone(),
        crate::http::network::RemoteAddress(remote),
        Bytes::from(serde_json::to_vec(&request).expect("A05 prepared fixture")),
    )
    .await;
    let (status, _) = control_body(response).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "invalid observation credentials do not reject valid capability control"
    );
    let token = "a05-prepared-observation-owned-token";
    fixture
        .store
        .create_token(
            &plurx_core::auth::hash_token(token),
            route
                .principal
                .local_user_id()
                .expect("A05 fixture is Local"),
            None,
        )
        .await
        .expect("A05 prepared fixture");
    headers.insert(
        "authorization",
        format!("Bearer {token}")
            .parse()
            .expect("A05 prepared fixture"),
    );
    assert!(super::prepared_link::authenticate(
        &fixture.state,
        &headers,
        remote,
        std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE
    )
    .await
    .is_some());
    assert!(
        super::prepared_link::authenticate(
            &fixture.state,
            &headers,
            remote,
            std::time::Instant::now()
        )
        .await
        .is_none(),
        "expired original deadline is not renewed"
    );
    headers.remove("X-Plurx-Link-Receipt");
    assert!(
        super::prepared_link::authenticate(
            &fixture.state,
            &headers,
            remote,
            std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE
        )
        .await
        .is_some(),
        "authenticated observation may register future receipts without claiming incumbent Link"
    );
}

#[tokio::test]
async fn auto_receipt_bootstrap_requires_own_eof_and_cannot_admit_upgrade() {
    use super::link_receipts::ClientLinkSample;
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let dir = crate::test_tempdir().expect("source");
    let playback = unique_playback_id("auto-receipt-bootstrap");
    let (fixture, _, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let control = preparing_control_request(&route);
    accepted_exchange(&fixture, &route, &control).await;
    let user = fixture
        .store
        .get_user(route.principal.local_user_id().expect("local"))
        .await
        .expect("user query")
        .expect("user");
    let token = "auto-receipt-bootstrap-owned-token";
    fixture
        .store
        .create_token(&plurx_core::auth::hash_token(token), user.id, None)
        .await
        .expect("token");
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Bearer {token}").parse().expect("auth"),
    );
    headers.insert("user-agent", "Mozilla/5.0".parse().expect("UA"));
    let remote = Some("192.0.2.8:12345".parse().expect("peer"));
    let http = super::prepared_link::authenticate(
        &fixture.state,
        &headers,
        remote,
        std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE,
    )
    .await
    .expect("authenticated without receipt");
    let observation = super::prepared_link::capture(
        &fixture.state,
        &route,
        &control,
        crate::playback_control::ControlDisposition::Accepted,
        Some(http),
    )
    .await
    .expect("accepted ask");
    let file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("file query")
        .expect("file");
    assert!(
        observation
            .current_link(
                &fixture.state,
                &file,
                &fixture.state.node_id,
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "no nonce is still Unknown incumbent Link"
    );
    let digest = [12; 32];
    let candidate = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Encode,
        normalized_geometry: true,
        width: 1280,
        height: 720,
        target_height: 720,
        planned_codec: None,
        average_bps: Some(4_000_000),
        peak_bps: Some(6_000_000),
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let mut request = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json)
        .expect("recipe")
        .request;
    request.kind = crate::transcode::SessionKind::Transcode { height: 720 };
    request.candidate_context = Some(Box::new(
        crate::transcode::CandidateExecutionContext::for_candidate_test(
            &candidate,
            digest,
            fixture.state.node_id.clone(),
        ),
    ));
    assert!(
        observation
            .proposed_proof(
                &fixture.state,
                &file,
                &mut request,
                &candidate,
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "registration does not substitute for measured admission"
    );
    let proof = observation
        .receipt_registration(
            &fixture.state,
            &file,
            &request,
            &candidate,
            super::link_receipts::advisory_deadline(),
        )
        .await
        .expect("own measurement binding");
    assert!(
        !proof.has_transition_admission(),
        "bootstrap cannot authorize Auto upgrade"
    );
    let mut copy_request = request.clone();
    copy_request.kind = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    for route in [CandidateRoute::Original, CandidateRoute::Remux] {
        let copy_candidate = QualityCandidate {
            processed_dv: false,
            route,
            ..candidate.clone()
        };
        copy_request
            .candidate_context
            .as_mut()
            .expect("context")
            .selected_candidate = copy_candidate.clone();
        assert!(
            observation
                .receipt_registration(
                    &fixture.state,
                    &file,
                    &copy_request,
                    &copy_candidate,
                    super::link_receipts::advisory_deadline()
                )
                .await
                .is_none(),
            "copy/original registration retains existing measured/trial admission"
        );
    }
    let mut mismatched = candidate.clone();
    mismatched.recipe_digest = [13; 32];
    assert!(
        observation
            .receipt_registration(
                &fixture.state,
                &file,
                &request,
                &mismatched,
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "exact recipe binding"
    );
    let staged = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let deadline = unix_ms() + 15_000;
    assert!(
        observation
            .gate
            .stage_preparation_for_owner(
                incarnation.clone(),
                control.generation.clone(),
                deadline,
                i64::try_from(control.control_epoch).expect("epoch"),
                Some(control.selection.desired().digest())
            )
            .await
    );
    let activation = plurx_core::domain::MediaSessionActivation {
        incarnation_id: incarnation.clone(),
        session_id: staged.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        playback_id: playback,
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: None,
        request_fingerprint: "a".repeat(64),
        owner_node_id: fixture.state.node_id.clone(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: unix_ms(),
        lease_expires_at_ms: deadline,
        expected_desired_revision: None,
    };
    assert!(fixture
        .store
        .activate_media_session(&activation)
        .await
        .expect("activation")
        .is_some());
    let cancelled = tokio_util::sync::CancellationToken::new();
    proof
        .register(
            &fixture.state,
            &staged,
            &incarnation,
            deadline,
            cancelled.clone(),
        )
        .await;
    let (nonce, eof) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00002.m4s", "own-etag", 4096, Some(2000), true)
        .expect("registered own body");
    let sample = ClientLinkSample {
        receipt: nonce,
        object_name: "seg00002.m4s".into(),
        etag: "own-etag".into(),
        body_bytes: 4096,
        body_duration_ms: 1000,
        age_ms: 0,
        network_load: Some(true),
        from_cache: Some(false),
        producer_paced: Some(false),
        cause: plurx_core::domain::NetworkPriorCause::Link,
        negative: false,
        media_duration_ms: Some(2000),
        presenting: true,
        stalled: false,
        runway_ms: 12000,
    };
    let mut network = crate::http::network::identity(&headers, remote).expect("network");
    network.user_id = Some(user.id);
    network.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
        user.id,
        user.created_at,
        &user.password_hash,
    ));
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &sample)
            .await
            .is_none(),
        "header alone is not completion"
    );
    eof(std::time::Instant::now(), unix_ms());
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &sample)
            .await
            .is_some(),
        "only this stage's authenticated EOF counts"
    );
    let (late_nonce, late_eof) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00003.m4s", "late-etag", 4096, Some(2000), true)
        .expect("later body");
    late_eof(std::time::Instant::now(), unix_ms());
    cancelled.cancel();
    let late = ClientLinkSample {
        receipt: late_nonce,
        object_name: "seg00003.m4s".into(),
        etag: "late-etag".into(),
        ..sample
    };
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &late)
            .await
            .is_none(),
        "cancelled stage cannot claim completed bytes"
    );
}
#[tokio::test]
async fn a05_prepared_auth_ignores_all_forwarding_headers_and_requires_ipv4_socket() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("a05-peer-only-observation-auth");
    let (fixture, _, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let token = "a05-peer-only-observation-owned-token";
    fixture
        .store
        .create_token(
            &plurx_core::auth::hash_token(token),
            route
                .principal
                .local_user_id()
                .expect("A05 fixture is Local"),
            None,
        )
        .await
        .expect("owned authentication token");
    let mut headers = HeaderMap::new();
    headers.insert(
        "X-Plurx-Link-Receipt",
        uuid::Uuid::new_v4().to_string().parse().expect("nonce"),
    );
    headers.insert(
        "authorization",
        format!("Bearer {token}").parse().expect("authorization"),
    );
    headers.insert("forwarded", "for=198.51.100.9".parse().expect("forwarded"));
    headers.insert("x-forwarded-for", "203.0.113.9".parse().expect("xff"));
    headers.insert("x-real-ip", "192.0.99.9".parse().expect("real ip"));
    let remote = Some("192.0.2.8:12345".parse().expect("IPv4 socket"));
    let observation = super::prepared_link::authenticate(
        &fixture.state,
        &headers,
        remote,
        std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE,
    )
    .await
    .expect("actual IPv4 peer authority");
    assert_eq!(observation.network_fingerprint(), "192.0.2.0/24");
    for unsupported in [
        None,
        Some("[2001:db8::8]:12345".parse().expect("IPv6 socket")),
    ] {
        assert!(
            super::prepared_link::authenticate(
                &fixture.state,
                &headers,
                unsupported,
                std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE
            )
            .await
            .is_none(),
            "forwarding headers cannot authorize a missing or unsupported socket"
        );
    }
    headers.remove("forwarded");
    headers.remove("x-forwarded-for");
    assert!(
        super::prepared_link::authenticate(
            &fixture.state,
            &headers,
            None,
            std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE
        )
        .await
        .is_none(),
        "X-Real-IP alone cannot authorize an absent socket"
    );
}

#[tokio::test]
async fn a05_unknown_original_prepared_branch_requires_authenticated_incumbent_and_own_stage_body()
{
    use super::link_receipts::{ClientLinkSample, SessionBinding};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let dir = crate::test_tempdir().expect("source");
    let playback = unique_playback_id("a05-unknown-original");
    // An automatic session's evidence counts only behind a proved
    // incumbent, so the route is a real Auto incumbent: it serves the
    // fixture's actual source and selected this candidate, the one its
    // link receipts are bound to below.
    let incumbent_digest = [7; 32];
    let incumbent = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest(incumbent_digest),
        recipe_digest: incumbent_digest,
        route: CandidateRoute::Encode,
        planned_codec: None,
        normalized_geometry: true,
        width: 1920,
        height: 1080,
        target_height: 1080,
        average_bps: Some(8_000_000),
        peak_bps: Some(12_000_000),
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let session_id = uuid::Uuid::new_v4().to_string();
    let published = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    let (fixture, session, route) =
        staging_route_with_incumbent_on(published, session_id, &playback, Some(incumbent.clone()))
            .await;
    let control = preparing_control_request(&route);
    accepted_exchange(&fixture, &route, &control).await;
    let user = fixture
        .store
        .get_user(
            route
                .principal
                .local_user_id()
                .expect("A05 fixture is Local"),
        )
        .await
        .expect("user query")
        .expect("user");
    let token = "a05-unknown-original-owned-token";
    fixture
        .store
        .create_token(&plurx_core::auth::hash_token(token), user.id, None)
        .await
        .expect("token");
    let remote = Some("192.0.2.8:12345".parse().expect("peer"));
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Bearer {token}").parse().expect("auth"),
    );
    headers.insert("user-agent", "Mozilla/5.0".parse().expect("UA"));
    let mut network = crate::http::network::identity(&headers, remote).expect("network");
    network.user_id = Some(user.id);
    network.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
        user.id,
        user.created_at,
        &user.password_hash,
    ));
    let file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("file query")
        .expect("file");
    let source =
        super::link_receipts::binding(&network, &file, incumbent.recipe_digest, incumbent.route)
            .await
            .expect("source identity");
    fixture.state.link_receipts.register(SessionBinding {
        source,
        session: session.clone(),
        incarnation: route.incarnation_id.clone(),
        owner_epoch: route.owner_epoch,
    });
    let (nonce, eof) = fixture
        .state
        .link_receipts
        .mint(
            &session,
            "seg00001.m4s",
            "incumbent-etag",
            4_000_000,
            Some(4000),
            true,
        )
        .expect("body");
    let sample = ClientLinkSample {
        receipt: nonce.clone(),
        object_name: "seg00001.m4s".into(),
        etag: "incumbent-etag".into(),
        body_bytes: 4_000_000,
        body_duration_ms: 1000,
        age_ms: 0,
        network_load: Some(true),
        from_cache: Some(false),
        producer_paced: Some(false),
        cause: plurx_core::domain::NetworkPriorCause::Link,
        negative: false,
        media_duration_ms: Some(4000),
        presenting: true,
        stalled: false,
        runway_ms: 12000,
    };
    headers.insert("X-Plurx-Link-Receipt", nonce.parse().expect("nonce"));
    let http = super::prepared_link::authenticate(
        &fixture.state,
        &headers,
        remote,
        std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE,
    )
    .await
    .expect("ordinary auth");
    let observation = super::prepared_link::capture(
        &fixture.state,
        &route,
        &control,
        crate::playback_control::ControlDisposition::Accepted,
        Some(http),
    )
    .await
    .expect("accepted actor");
    let digest = [12; 32];
    let candidate = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Remux,
        planned_codec: None,
        normalized_geometry: true,
        width: 3840,
        height: 2160,
        target_height: 2160,
        average_bps: Some(90_000_000),
        peak_bps: None,
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let mut request = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json)
        .expect("recipe")
        .request;
    request.candidate_context = Some(Box::new(
        crate::transcode::CandidateExecutionContext::for_candidate_test(
            &candidate,
            digest,
            fixture.state.node_id.clone(),
        ),
    ));
    assert!(
        observation
            .proposed_proof(
                &fixture.state,
                &file,
                &mut request,
                &candidate,
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "header without EOF cannot start a trial"
    );
    eof(std::time::Instant::now(), unix_ms());
    assert!(fixture
        .state
        .link_receipts
        .accept(&fixture.state, &network, Some(&session), &sample)
        .await
        .is_some());
    let proof = observation
        .proposed_proof(
            &fixture.state,
            &file,
            &mut request,
            &candidate,
            super::link_receipts::advisory_deadline(),
        )
        .await
        .expect("authenticated unknown-cost copy trial");
    assert!(
        request
            .candidate_context
            .as_ref()
            .expect("context")
            .retained_output
            .is_none(),
        "trial never invents retained full output"
    );
    let mut known = candidate.clone();
    known.peak_bps = Some(90_000_000);
    assert!(
        observation
            .proposed_proof(
                &fixture.state,
                &file,
                &mut request,
                &known,
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "known cost cannot become unknown trial"
    );
    let staged = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let deadline = unix_ms() + 15000;
    assert!(
        observation
            .gate
            .stage_preparation_for_owner(
                incarnation.clone(),
                control.generation.clone(),
                deadline,
                i64::try_from(control.control_epoch).expect("epoch"),
                Some(control.selection.desired().digest())
            )
            .await
    );
    let activation = plurx_core::domain::MediaSessionActivation {
        incarnation_id: incarnation.clone(),
        session_id: staged.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        playback_id: playback,
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: None,
        request_fingerprint: "a".repeat(64),
        owner_node_id: fixture.state.node_id.clone(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: unix_ms(),
        lease_expires_at_ms: deadline,
        expected_desired_revision: None,
    };
    assert!(fixture
        .store
        .activate_media_session(&activation)
        .await
        .expect("stage activation")
        .is_some());
    proof
        .register(
            &fixture.state,
            &staged,
            &incarnation,
            deadline,
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    let (own_nonce, own_eof) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00002.m4s", "own-etag", 4096, Some(2000), true)
        .expect("registered trial body");
    let own = ClientLinkSample {
        receipt: own_nonce,
        object_name: "seg00002.m4s".into(),
        etag: "own-etag".into(),
        body_bytes: 4096,
        media_duration_ms: Some(2000),
        ..sample
    };
    assert!(fixture
        .state
        .link_receipts
        .accept(&fixture.state, &network, Some(&staged), &own)
        .await
        .is_none());
    own_eof(std::time::Instant::now(), unix_ms());
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &own)
            .await
            .is_some(),
        "trial acquires its own authenticated body"
    );
    let (late_nonce, late_eof) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00003.m4s", "late-etag", 4096, Some(2000), true)
        .expect("late body");
    late_eof(std::time::Instant::now(), unix_ms());
    let late = ClientLinkSample {
        receipt: late_nonce,
        object_name: "seg00003.m4s".into(),
        etag: "late-etag".into(),
        ..own
    };
    assert!(
        observation
            .gate
            .begin_abort_preparation_for_owner(
                &incarnation,
                i64::try_from(control.control_epoch).expect("epoch")
            )
            .await
    );
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &late)
            .await
            .is_none(),
        "aborted trial cannot claim a late completed body"
    );
}

#[tokio::test]
async fn a05_staged_intake_uses_own_eof_and_refuses_aborted_actor_without_claim() {
    a05_staged_intake_fixture(0).await;
}

#[tokio::test]
async fn a05_staged_intake_timeout_is_unknown_and_preserves_raw_claim_retry() {
    a05_staged_intake_fixture(1).await;
}

#[tokio::test]
async fn a05_staged_intake_abort_during_final_route_await_invalidates_token_without_claim() {
    a05_staged_intake_fixture(2).await;
}

#[tokio::test]
async fn a05_committed_preparation_drops_staged_proof_and_binds_as_ordinary() {
    a05_staged_intake_fixture(3).await;
}

#[tokio::test]
async fn a05_aborted_preparation_retires_staged_proof_and_binding() {
    a05_staged_intake_fixture(4).await;
}

async fn a05_staged_intake_fixture(mode: u8) {
    use super::link_receipts::ClientLinkSample;
    use plurx_core::domain::{CredentialGeneration, MediaSessionActivation, NetworkPriorCause};
    use plurx_core::playback::candidate::CandidateRoute;
    let dir = crate::test_tempdir().expect("A05 prepared fixture");
    let playback = unique_playback_id("a05-staged-intake");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let request = preparing_control_request(&route);
    accepted_exchange(&fixture, &route, &request).await;
    let gate = fixture
        .state
        .transcode
        .session_preparation_gate(&session)
        .await
        .expect("A05 prepared fixture");
    let desired = request.selection.desired().digest();
    let fence = gate
        .accepted_observation(crate::playback_control::AcceptedControlIdentity {
            generation: request.generation.clone(),
            owner_epoch: request.control_epoch,
            client_instance_id: request.client_instance_id.clone(),
            sequence: request.sequence,
            fingerprint: request.fingerprint().expect("A05 prepared fixture"),
            desired_digest: desired.clone(),
        })
        .await
        .expect("A05 prepared fixture");
    let staged = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let now = unix_ms();
    let deadline = now + 60_000;
    assert!(
        gate.stage_preparation_for_owner(
            incarnation.clone(),
            request.generation.clone(),
            deadline,
            i64::try_from(request.control_epoch).expect("A05 prepared fixture"),
            Some(desired)
        )
        .await
    );
    let activation = MediaSessionActivation {
        incarnation_id: incarnation.clone(),
        session_id: staged.clone(),
        principal: route.principal.clone(),
        playback_id: playback.clone(),
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: None,
        request_fingerprint: "a".repeat(64),
        owner_node_id: fixture.state.node_id.clone(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: deadline,
        expected_desired_revision: None,
    };
    assert!(fixture
        .store
        .activate_media_session(&activation)
        .await
        .expect("A05 prepared fixture")
        .is_some());
    let user = fixture
        .store
        .get_user(
            route
                .principal
                .local_user_id()
                .expect("A05 fixture is Local"),
        )
        .await
        .expect("A05 prepared fixture")
        .expect("A05 prepared fixture");
    let network = crate::telemetry::NetworkIdentity {
        user_id: Some(user.id),
        credential_generation: Some(CredentialGeneration::derive(
            user.id,
            user.created_at,
            &user.password_hash,
        )),
        client_class: "web".into(),
        network_fingerprint: "192.0.2.0/24".into(),
    };
    let file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("A05 prepared fixture")
        .expect("A05 prepared fixture");
    let source = super::link_receipts::binding(&network, &file, [7; 32], CandidateRoute::Encode)
        .await
        .expect("A05 prepared fixture");
    let binding = super::link_receipts::SessionBinding {
        source,
        session: staged.clone(),
        incarnation: incarnation.clone(),
        owner_epoch: 1,
    };
    fixture.state.link_receipts.register_staged(
        binding,
        super::prepared_link::StagedProof {
            stage: gate
                .staged_observation_is_current(fence.clone(), incarnation.clone(), deadline)
                .await
                .expect("A05 prepared fixture"),
            gate: Arc::clone(&gate),
            fence,
            incarnation: incarnation.clone(),
            owner_epoch: 1,
            deadline_unix_ms: deadline,
            cancelled: tokio_util::sync::CancellationToken::new(),
            trial_deadline: None,
        },
    );
    let (nonce, eof) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00001.m4s", "etag", 4096, Some(4000), true)
        .expect("A05 prepared fixture");
    let mut sample = ClientLinkSample {
        receipt: nonce,
        object_name: "seg00001.m4s".into(),
        etag: "etag".into(),
        body_bytes: 4096,
        body_duration_ms: 1000,
        age_ms: 0,
        network_load: Some(true),
        from_cache: Some(false),
        producer_paced: Some(false),
        cause: NetworkPriorCause::Link,
        negative: false,
        media_duration_ms: Some(4000),
        presenting: false,
        stalled: false,
        runway_ms: 0,
    };
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &sample)
            .await
            .is_none(),
        "header without own EOF is not proof"
    );
    eof(std::time::Instant::now(), now);
    struct StalledObservation;
    impl crate::playback_control::PreparationGate for StalledObservation {
        fn stage_preparation_for_owner<'a>(
            &'a self,
            _: String,
            _: String,
            _: i64,
            _: i64,
            _: Option<String>,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(async { false })
        }
        fn may_commit_preparation_for_owner<'a>(
            &'a self,
            _: &'a str,
            _: i64,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(async { false })
        }
        fn begin_abort_preparation_for_owner<'a>(
            &'a self,
            _: &'a str,
            _: i64,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(async { false })
        }
        fn reject_preparation_commit_for_owner<'a>(
            &'a self,
            _: &'a str,
            _: i64,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(async { false })
        }
        fn settle_preparation_for_owner<'a>(
            &'a self,
            _: &'a str,
            _: bool,
            _: i64,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(async { false })
        }
        fn observation_is_current<'a>(
            &'a self,
            _: crate::playback_control::AcceptedControlFence,
        ) -> crate::playback_control::GateAnswer<'a> {
            Box::pin(std::future::pending())
        }
    }
    if mode == 3 {
        fixture
            .store
            .settle_media_session_activation(
                &activation,
                plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                    publication_ready_at_ms: 0,
                },
                now,
            )
            .await
            .expect("commit")
            .expect("published successor");
        let committed = fixture
            .store
            .media_session_route(&staged)
            .await
            .expect("route query")
            .expect("committed route");
        assert!(
            fixture
                .state
                .link_receipts
                .accept(&fixture.state, &network, Some(&staged), &sample)
                .await
                .is_none(),
            "a staged row outliving its commit refuses the committed route"
        );
        fixture
            .state
            .link_receipts
            .settle_committed(&committed, &fixture.state.node_id);
        assert!(
            fixture
                .state
                .link_receipts
                .accept(&fixture.state, &network, Some(&staged), &sample)
                .await
                .is_some(),
            "the committed successor accepts its completed body as an ordinary binding"
        );
        assert!(
            fixture
                .state
                .link_receipts
                .current_positive_until(
                    &fixture.state,
                    &network,
                    &file,
                    Some(&sample.receipt),
                    Some(&playback),
                    Some(&fixture.state.node_id),
                    super::link_receipts::advisory_deadline()
                )
                .await
                .is_some(),
            "the committed successor proves like any registered session"
        );
        assert!(
            fixture
                .state
                .link_receipts
                .mint(&staged, "seg00002.m4s", "etag2", 4096, Some(4000), true)
                .is_some(),
            "the committed successor keeps minting after its stage ends"
        );
        return;
    }
    if mode == 4 {
        fixture
            .state
            .link_receipts
            .retire_staged(&staged, &incarnation);
        assert!(
            fixture
                .state
                .link_receipts
                .mint(&staged, "seg00002.m4s", "etag2", 4096, Some(4000), true)
                .is_none(),
            "a retired stage mints nothing"
        );
        assert!(
            fixture
                .state
                .link_receipts
                .accept(&fixture.state, &network, Some(&staged), &sample)
                .await
                .is_none(),
            "a retired stage accepts nothing"
        );
        return;
    }
    if mode == 2 {
        let pause = super::pause_staged_link_route_result(&fixture.state);
        let intake =
            fixture
                .state
                .link_receipts
                .accept(&fixture.state, &network, Some(&staged), &sample);
        tokio::pin!(intake);
        let held = tokio::select! {
            held = pause.reached() => held,
            _ = &mut intake => panic!("intake must suspend inside final route result await"),
        };
        assert!(
            gate.begin_abort_preparation_for_owner(
                &incarnation,
                i64::try_from(request.control_epoch).expect("A05 prepared fixture")
            )
            .await
        );
        held.release();
        assert!(
            intake.await.is_none(),
            "same desired digest cannot rescue an aborted stage token"
        );
        assert!(
            !fixture
                .state
                .link_receipts
                .raw_claimed_for_test(&sample.receipt),
            "refusal cannot consume raw claim"
        );
        return;
    }
    if mode == 1 {
        fixture
            .state
            .link_receipts
            .replace_staged_gate_for_test(&staged, Arc::new(StalledObservation));
        let query_started = std::time::Instant::now();
        assert!(
            fixture
                .state
                .link_receipts
                .accept(&fixture.state, &network, Some(&staged), &sample)
                .await
                .is_none(),
            "unresponsive optional observational query is bounded Unknown"
        );
        assert!(query_started.elapsed() < Duration::from_millis(500));
        fixture
            .state
            .link_receipts
            .replace_staged_gate_for_test(&staged, Arc::clone(&gate));
    }
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &sample)
            .await
            .is_some(),
        "own completed body is observable before commit"
    );
    assert!(
        fixture
            .state
            .link_receipts
            .current_positive_until(
                &fixture.state,
                &network,
                &file,
                Some(&sample.receipt),
                Some(&playback),
                Some(&fixture.state.node_id),
                super::link_receipts::advisory_deadline()
            )
            .await
            .is_none(),
        "staged proof cannot lend incumbent admission"
    );
    let (second, complete) = fixture
        .state
        .link_receipts
        .mint(&staged, "seg00002.m4s", "etag2", 4096, Some(4000), true)
        .expect("A05 prepared fixture");
    complete(std::time::Instant::now(), now);
    sample.receipt = second;
    sample.object_name = "seg00002.m4s".into();
    sample.etag = "etag2".into();
    assert!(
        gate.begin_abort_preparation_for_owner(
            &incarnation,
            i64::try_from(request.control_epoch).expect("A05 prepared fixture")
        )
        .await
    );
    assert!(
        fixture
            .state
            .link_receipts
            .accept(&fixture.state, &network, Some(&staged), &sample)
            .await
            .is_none(),
        "aborted actor refuses its still-completed body"
    );
}

#[test]
fn planning_binding_detects_same_timestamp_probe_and_generation_changes() {
    let mut snapshot = plurx_core::store::PlaybackPlanningSnapshot {
        file: staged_source_file(),
        probe_json: Some("{\"streams\":[]}".to_owned()),
        settings: Default::default(),
        capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
        generation: 1,
        item_title: None,
    };
    let original = crate::media_pool::PlanningBinding::from_snapshot(&snapshot);
    snapshot.probe_json = Some("{\"streams\":[{\"codec_name\":\"hevc\"}]}".to_owned());
    assert_ne!(
        original,
        crate::media_pool::PlanningBinding::from_snapshot(&snapshot)
    );
    snapshot.probe_json = Some("{\"streams\":[]}".to_owned());
    snapshot.generation += 1;
    assert_ne!(
        original,
        crate::media_pool::PlanningBinding::from_snapshot(&snapshot)
    );
    assert_eq!(snapshot.file.mtime, staged_source_file().mtime);
}

#[test]
fn planning_binding_versions_capacity_without_mutating_recipe_or_raw_settings() {
    let mut snapshot = plurx_core::store::PlaybackPlanningSnapshot {
        file: staged_source_file(),
        probe_json: None,
        settings: Default::default(),
        capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
        generation: 1,
        item_title: None,
    };
    let original = crate::media_pool::PlanningBinding::from_snapshot(&snapshot);
    snapshot
        .settings
        .insert(plurx_core::store::keys::MAX_HW_SESSIONS.into(), "0".into());
    let zero = crate::media_pool::PlanningBinding::from_snapshot(&snapshot);
    assert_ne!(
        original, zero,
        "raw key presence is bound even with equal generation"
    );
    snapshot
        .settings
        .insert(plurx_core::store::keys::MAX_HW_SESSIONS.into(), "00".into());
    assert_ne!(
        zero,
        crate::media_pool::PlanningBinding::from_snapshot(&snapshot),
        "not parsed-number normalization"
    );
    snapshot.settings.clear();
    snapshot.capacity.binding[0] ^= 1;
    assert_ne!(
        original,
        crate::media_pool::PlanningBinding::from_snapshot(&snapshot),
        "schema/marker-only identity is bound"
    );
    snapshot.capacity.binding[0] ^= 1;
    use sha2::{Digest, Sha256};
    let v1 = serde_json::to_vec(&(
        "plurx:planning-source-reorder:v1",
        &snapshot.file,
        &snapshot.probe_json,
        crate::transcode::TranscodeManager::vod_reorder_from_snapshot_for_test(&snapshot),
    ))
    .expect("old tuple");
    assert_ne!(
        original.source_digest,
        hex::encode(Sha256::digest(v1)),
        "old peers must mismatch safely"
    );
    assert_eq!(snapshot.file.id, staged_source_file().id);
    assert!(snapshot.settings.is_empty());
}

#[tokio::test]
async fn original_copy_keeps_the_accepted_hdr10plus_peak_across_worker_handoff() {
    let mut source = dolby_vision_p7_file();
    // Checked to carry no HDR10+ of its own, so generation may join it.
    source.hdr10plus_authored = Some(false);
    let state = resolver_state();
    let mut fingerprints = Vec::new();
    for peak in [None, Some(1000)] {
        let mut caps = caps_v2(
            r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"present":["pq"]}],
                "audio":["aac","eac3"],"containers":["mp4"],"transports":["hls"],
                "display":{"hdr":true}}"#,
        );
        caps.display.as_mut().expect("display").max_nits = peak;
        let resolved = resolve_plan(
            PlanInputs {
                snapshot: None,
                state: &state,
                user_id: 7,
                file_id: source.id,
                source: Some(&source),
                network_prior: None,
                network_identity: None,
                incumbent_receipt: None,
            },
            None,
            CreateSession {
                playback_id: "original-copy-hdr10plus-peak".into(),
                caps: Some(caps),
                copy: Some(true),
                quality_auto: Some(false),
                ..bare_create()
            },
        )
        .await
        .expect("Original copy plan");
        fingerprints.push(resolved.intent_fingerprint);
        assert!(resolved.request.candidate_context.is_none());
        let wire = serde_json::to_value(&resolved.request).expect("worker recipe");
        assert_eq!(wire.get("hdr10plus_known_peak").is_some(), peak.is_some());
        let worker = serde_json::from_value(wire).expect("worker accepts the recipe");
        for request in [&resolved.request, &worker] {
            assert_eq!(
                crate::hdr10plus_copy_serving::wants_generated(request),
                peak.is_none()
            );
        }
    }
    assert_ne!(fingerprints[0], fingerprints[1]);
}

/// A viewer on Original has no Auto candidate. Its converted Profile 7 copy
/// must still reach the post-first-frame reconstruction, through the ask it
/// was accepted with: without one the upgrade gates answered "no upgrade" in
/// silence and only Auto plays were ever offered FEL (E-5C355069F5).
#[tokio::test]
async fn an_original_copy_without_a_candidate_is_offered_fel_reconstruction() {
    use crate::transcode::{SessionKind, TranscodeManager};
    use plurx_core::store::keys;
    use plurx_core::transcode::dv_processing::DvDestination;
    let mut file = dolby_vision_p7_file();
    file.dolby_vision.el_present = Some(true);
    file.dolby_vision.rpu_present = Some(true);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 1,
        codec: "eac3".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        channel_layout: Some("5.1".into()),
        language: None,
        title: None,
        default: true,
    }];
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["sdr","pq"],"max_height":2160}],
        "containers":["mkv","mp4"],"transports":["hls"],"dv_transport":"hls","audio":["aac","eac3"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
            {"codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}]}"#,
    );
    let mut snapshot = plurx_core::store::PlaybackPlanningSnapshot {
        file: file.clone(),
        probe_json: None,
        settings: Default::default(),
        capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
        generation: 1,
        item_title: None,
    };
    snapshot
        .settings
        .insert(keys::DV_FEL_REENCODE.into(), "1".into());
    snapshot
        .settings
        .insert(keys::DV_CONVERT.into(), "1".into());
    // What the Android app sends on Original: a copy, not Auto, no rung.
    let body = || CreateSession {
        processed_upgrade: None,
        playback_id: "original-p81".into(),
        copy: Some(true),
        quality_auto: Some(false),
        preserve_dolby_vision: Some(true),
        caps: Some(caps.clone()),
        ..bare_create()
    };
    assert!(!body().candidate_auto_policy(), "Original is not Auto");
    let review = || review_client_plan(&caps, None, &file, &capable_node(), true, false, NOW_MS);
    assert!(
        review().convert_dolby_vision,
        "P7 converts to 8.1 for this client"
    );
    // The create path itself, not a hand-built request.
    let state = resolver_state();
    let resolved = resolve_plan(
        PlanInputs {
            snapshot: None,
            state: &state,
            user_id: 7,
            file_id: file.id,
            source: Some(&file),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        Some(review()),
        body(),
    )
    .await
    .expect("Original copy plan");
    assert!(
        !resolved.candidate_auto_policy,
        "Original stays out of Auto policy"
    );
    let request = resolved.request;
    assert!(matches!(
        request.kind,
        SessionKind::Copy {
            convert_dolby_vision: true,
            ..
        }
    ));
    assert!(
        request.candidate_context.is_none(),
        "Original binds no candidate"
    );
    let ask = request
        .accepted_processed_ask
        .as_deref()
        .expect("create derives the accepted ask");
    assert_eq!(
        ask.route,
        plurx_core::playback::candidate::CandidateRoute::Remux
    );
    // A copy runs the source raster, not the Auto fallback rung planning
    // resolved; the FEL qualification continuation compares this same height.
    let source_height = u32::try_from(file.height.expect("source height")).expect("height");
    assert_eq!(ask.target_height, source_height);
    assert_eq!(request.processed_ask_target_height(), Some(source_height));
    assert_eq!(
        ask.catalog_query
            .as_ref()
            .and_then(|query| query.copy_contract)
            .map(|contract| contract.2),
        Some(true),
        "the reviewed conversion scope, frozen before the body is consumed"
    );
    // Without the ask (the start as it was before) the gates skipped it in silence.
    let mut bare = request.clone();
    bare.accepted_processed_ask = None;
    #[cfg(target_os = "linux")]
    assert_eq!(
        TranscodeManager::processed_upgrade_gates(&bare, &snapshot, false),
        Ok(None)
    );
    let height = i64::from(source_height) & !1;
    let (trial, _) = TranscodeManager::processed_qualification_input(&snapshot, &request, height)
        .expect("an accepted Original copy reaches FEL qualification");
    assert_eq!(trial.kind, SessionKind::Transcode { height });
    assert_eq!(
        trial.dv_processing_destination,
        Some(DvDestination::Profile81)
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        TranscodeManager::processed_upgrade_gates(&request, &snapshot, false),
        Ok(Some(DvDestination::Profile81)),
        "the create registers the upgrade instead of skipping it"
    );
    // A legacy-Auto stall reopen (no intent, no quality answer) is stepped
    // down a rung by the manager after create, so no ask can describe it: it
    // carries none, and its plan says why.
    let stalled = resolve_plan(
        PlanInputs {
            snapshot: None,
            state: &state,
            user_id: 7,
            file_id: file.id,
            source: Some(&file),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        Some(review()),
        CreateSession {
            quality_auto: None,
            previous_session_id: Some("4f6b2c1e-8d3a-4b7f-9c2e-1a5d6e7f8091".into()),
            reopen_reason: Some(crate::transcode::ReopenReason::Stall),
            ..body()
        },
    )
    .await
    .expect("stall reopen plan");
    assert!(stalled.request.automatic);
    assert!(stalled.request.accepted_processed_ask.is_none());
    assert!(
        stalled
            .plan_notes
            .iter()
            .any(|note| note.contains("stall recovery")),
        "{:?}",
        stalled.plan_notes
    );
}
/// Exercise the very helpers resolve_plan uses, then the real qualification
/// input seam. No fixture installs a copy_contract or processed destination.
#[tokio::test]
async fn reviewed_catalog_ingress_keeps_p81_scope_through_encode_and_reselection() {
    use crate::transcode::{SessionKind, TranscodeManager};
    use plurx_core::playback::audio::AudioAction;
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::store::keys;
    use plurx_core::transcode::dv_processing::{DvDestination, DvFallbackReason, DvSelection};
    let state = resolver_state();
    let mut file = dolby_vision_p7_file();
    file.dolby_vision.el_present = Some(true);
    file.dolby_vision.rpu_present = Some(true);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 2,
        codec: "eac3".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        channel_layout: Some("5.1".into()),
        language: None,
        title: None,
        default: true,
    }];
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["sdr","pq"],"max_height":2160}],
        "containers":["mkv","mp4"],"transports":["hls"],"dv_transport":"hls","hls_hevc_sample_entries":["hvc1"],"audio":["aac","eac3"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
            {"codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}]}"#,
    );
    let candidate = QualityCandidate {
        id: CandidateId::for_recipe_digest([0x81; 32]),
        recipe_digest: [0x81; 32],
        route: CandidateRoute::Encode,
        planned_codec: Some("hevc".into()),
        processed_dv: false,
        normalized_geometry: true,
        width: 320,
        height: 180,
        target_height: 180,
        average_bps: Some(1_000_000),
        peak_bps: Some(2_000_000),
        grade: plurx_core::transcode::OutputGrade::Hdr10,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let mut snapshot = plurx_core::store::PlaybackPlanningSnapshot {
        file: file.clone(),
        probe_json: None,
        settings: Default::default(),
        capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
        generation: 1,
        item_title: None,
    };
    for hdr in [false, true] {
        snapshot
            .settings
            .insert(keys::DV_HDR_PROCESSING.into(), u8::from(hdr).to_string());
        snapshot
            .settings
            .insert(keys::DV_FEL_REENCODE.into(), "1".into());
        snapshot
            .settings
            .insert(keys::DV_CONVERT.into(), "1".into());
        let body = || CreateSession {
            processed_upgrade: None,
            playback_id: "real-ingress-p81".into(),
            copy: Some(true),
            preserve_dolby_vision: Some(true),
            audio: Some(2),
            audio_offset_ms: Some(175),
            caps: Some(caps.clone()),
            ..bare_create()
        };
        let review =
            || review_client_plan(&caps, None, &file, &capable_node(), true, false, NOW_MS);
        assert!(
            review().convert_dolby_vision,
            "actual service conversion verdict"
        );
        // Same producer as resolve_plan, before geometry/Encode normalization.
        let query = body().selection_catalog_request(
            &file,
            &caps,
            body().reviewed_copy_scope(Some(&review())),
            false,
        );
        assert_eq!(
            query.copy_contract,
            Some((true, true, true)),
            "nonzero offset requires audio encoding"
        );
        let principal = plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 };
        let mut request = body().into_request(file.id, 180);
        let unselected_fingerprint = request.durable_intent_fingerprint(&principal);
        request.candidate_context = Some(Box::new(TranscodeManager::candidate_context(&candidate)));
        let fingerprint = request.durable_intent_fingerprint(&principal);
        assert_ne!(
            fingerprint, unselected_fingerprint,
            "selected candidate binds intent"
        );
        let context = request
            .candidate_context
            .as_mut()
            .expect("selected candidate");
        context.catalog_query = Some(query.clone());
        context.canonical_caps = Some(caps.clone());
        context.planning_snapshot = Some(Arc::new(snapshot.clone()));
        assert_eq!(
            request.durable_intent_fingerprint(&principal),
            fingerprint,
            "catalog provenance does not change original client intent bytes"
        );
        apply_plan_review(&mut request, review());
        // Both the original converted Copy and selected Encode must qualify.
        for encode in [false, true] {
            let mut selected = request.clone();
            normalize_catalog_selection(&mut selected, 180, !encode).expect("real normalization");
            assert!(
                selected.dv_processing_destination.is_none(),
                "ordinary fallback stays ordinary"
            );
            let (trial, projected) =
                TranscodeManager::processed_qualification_input(&snapshot, &selected, 180)
                    .expect("converted catalog input reaches P81 qualification");
            assert_eq!(trial.kind, SessionKind::Transcode { height: 180 });
            assert_eq!(
                trial.dv_processing_destination,
                Some(DvDestination::Profile81)
            );
            assert_eq!(projected.copy_contract, query.copy_contract);
            assert_eq!(trial.audio_index, Some(2));
            assert_eq!(trial.audio_offset_ms, 175);
            assert!(
                matches!(projected.audio_delivery.as_ref().expect("audio").action,
                AudioAction::Encode { ref codec, channels: 2, sample_rate: 48_000, .. } if codec == "aac")
            );
            assert!(matches!(
                TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &trial)
                    .expect("preflight"),
                DvSelection::KeepExisting(DvFallbackReason::AwaitingFirstWindow)
            ));
        }
        normalize_catalog_selection(&mut request, 180, false).expect("Encode selection");
        let mut described = candidate.clone();
        described.processed_dv = true;
        let mut remembered = request.clone();
        let context = remembered.candidate_context.as_mut().expect("context");
        context.selected_candidate = described.clone();
        state.transcode.remember_processed_candidate(&remembered);
        let lookup = body().selection_catalog_request(
            &file,
            &caps,
            body().reviewed_copy_scope(Some(&review())),
            false,
        );
        let descriptions = state
            .transcode
            .processed_quality_descriptions(&snapshot, &lookup);
        let reselected = descriptions
            .iter()
            .find(|row| row.id == described.id)
            .expect("same P81 description rediscovered");
        let mut context = TranscodeManager::candidate_context(reselected);
        context.catalog_query = Some(lookup);
        context.canonical_caps = Some(caps.clone());
        request.candidate_context = Some(Box::new(context));
        normalize_catalog_selection(&mut request, 180, false).expect("reselected Encode");
        assert_eq!(
            TranscodeManager::processed_qualification_input(&snapshot, &request, 180)
                .expect("description re-enters fresh qualification")
                .0
                .dv_processing_destination,
            Some(DvDestination::Profile81)
        );

        for (copy, native, conversion, fel) in [
            (true, true, true, true),
            (false, false, true, true),
            (true, false, false, true),
            (true, false, true, false),
        ] {
            let mut current = snapshot.clone();
            current
                .settings
                .insert(keys::DV_CONVERT.into(), u8::from(conversion).to_string());
            current
                .settings
                .insert(keys::DV_FEL_REENCODE.into(), u8::from(fel).to_string());
            let mut current_caps = caps.clone();
            if native {
                current_caps.video[0].dv_profiles.push(7);
            }
            let mut node = capable_node();
            node.dolby_vision_convert = conversion;
            let body = CreateSession {
                processed_upgrade: None,
                copy: Some(copy),
                caps: Some(current_caps.clone()),
                ..body()
            };
            let review = review_client_plan(&current_caps, None, &file, &node, true, hdr, NOW_MS);
            let query = body.selection_catalog_request(
                &file,
                &current_caps,
                body.reviewed_copy_scope(Some(&review)),
                false,
            );
            let mut ordinary = body.into_request(file.id, 180);
            let mut context = TranscodeManager::candidate_context(&candidate);
            context.catalog_query = Some(query);
            context.canonical_caps = Some(current_caps);
            ordinary.candidate_context = Some(Box::new(context));
            apply_plan_review(&mut ordinary, review);
            normalize_catalog_selection(&mut ordinary, 180, false).expect("ordinary Encode");
            let outcome = TranscodeManager::processed_qualification_input(&current, &ordinary, 180);
            assert!(
                !outcome
                    .as_ref()
                    .is_ok_and(|(trial, _)| trial.dv_processing_destination
                        == Some(DvDestination::Profile81)),
                "native/numeric/disabled conversion or FEL must not acquire P81"
            );
            if !copy && hdr {
                assert_eq!(
                    outcome
                        .expect("ordinary HDR10 remains eligible")
                        .0
                        .dv_processing_destination,
                    Some(DvDestination::Hdr10)
                );
            }
        }
    }
}

/// Compare the ordinary catalog recipe with execution BEFORE admission. Both
/// inputs come from production ingress; no fixture installs Copy tuple bits.
#[tokio::test]
async fn ordinary_copy_catalog_audio_matches_reconciled_execution() {
    use crate::transcode::{copy_candidate_recipe_digest, SessionKind, TranscodeManager};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::store::keys;
    #[cfg(target_os = "linux")]
    let state = resolver_state();
    let mut file = dolby_vision_p7_file();
    file.dolby_vision.el_present = Some(true);
    file.audio_streams = vec![
        plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 1,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            channel_layout: Some("stereo".into()),
            language: None,
            title: None,
            default: true,
        },
        plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 7,
            codec: "eac3".into(),
            channels: Some(6),
            sample_rate: Some(48_000),
            channel_layout: Some("5.1".into()),
            language: None,
            title: None,
            default: false,
        },
    ];
    // Missing/false stale AAC -> encode, true stale AAC -> passthrough,
    // and nonzero offset -> encode even with a compatible EAC3 sink.
    for (raw_aac, passthrough, offset, expected_aac) in [
        (None, false, 0, true),
        (Some(false), false, 0, true),
        (Some(true), true, 0, false),
        (Some(false), true, 175, true),
    ] {
        for route in ["native", "dv-declined", "converted-fallback"] {
            let mut caps_json = serde_json::json!({"v":2,
                "video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],
                    "present":["sdr","pq"],"max_height":2160}],
                "containers":["mkv","mp4"],"transports":["hls"],"dv_transport":"hls",
                "hls_hevc_sample_entries":["hvc1"],"audio":["aac"],
                "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]});
            if passthrough {
                caps_json["audio"]
                    .as_array_mut()
                    .expect("codecs")
                    .push("eac3".into());
                caps_json["audio_sinks"]
                    .as_array_mut()
                    .expect("sinks")
                    .push(serde_json::json!({
                    "codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}));
            }
            if route == "native" {
                caps_json["video"][0]["dv_profiles"]
                    .as_array_mut()
                    .expect("DV")
                    .push(7.into());
            }
            let caps: plurx_core::playback::DeviceCaps =
                serde_json::from_value(caps_json).expect("caps");
            let review = || {
                review_client_plan(
                    &caps,
                    None,
                    &file,
                    &capable_node(),
                    route != "dv-declined",
                    false,
                    NOW_MS,
                )
            };
            let mut body = CreateSession {
                processed_upgrade: None,
                playback_id: "ordinary-copy-audio".into(),
                copy: Some(true),
                aac: raw_aac,
                audio: Some(7),
                audio_offset_ms: Some(offset),
                preserve_dolby_vision: Some(route != "dv-declined"),
                caps: Some(caps.clone()),
                ..bare_create()
            };
            let mut snapshot = plurx_core::store::PlaybackPlanningSnapshot {
                file: file.clone(),
                probe_json: None,
                settings: Default::default(),
                generation: 1,
                item_title: None,
                capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            };
            snapshot
                .settings
                .insert(keys::DV_FEL_REENCODE.into(), "1".into());
            snapshot
                .settings
                .insert(keys::DV_CONVERT.into(), "1".into());
            // Same ordering as resolve_plan: original video scope, then actual
            // canonical track selection, then query (not a preselection AAC bit).
            let scope = body.reviewed_copy_scope(Some(&review()));
            body.audio = TranscodeManager::candidate_audio_from_snapshot(&snapshot, body.audio);
            assert_eq!(
                body.audio,
                Some(7),
                "selected nondefault stream index, not vector position"
            );
            let query = body.selection_catalog_request(&file, &caps, scope, false);
            let digest = |audio, offset, subtitle, tuple| {
                copy_candidate_recipe_digest(
                    &file,
                    audio,
                    offset,
                    subtitle,
                    tuple,
                    Some("source-version"),
                    Some("executable"),
                    Some("engine"),
                    (3840, 2160),
                    None,
                )
            };
            let catalog_digest = digest(
                query.audio_index,
                query.audio_offset_ms,
                query.subtitle_burn,
                query.copy_contract.expect("original Copy"),
            );
            let candidate = QualityCandidate {
                id: CandidateId::for_recipe_digest(catalog_digest),
                recipe_digest: catalog_digest,
                route: CandidateRoute::Remux,
                planned_codec: None,
                processed_dv: false,
                normalized_geometry: true,
                width: 3840,
                height: 2160,
                target_height: 2160,
                average_bps: None,
                peak_bps: None,
                grade: plurx_core::transcode::OutputGrade::Hdr10,
                decoder_compatible: true,
                complete_cache: false,
                sustainable: true,
            };
            let principal =
                plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 };
            let mut request = body.into_request(file.id, 2160);
            request.audio_claim =
                plurx_core::playback::audio::AudioClaim::from_caps(&caps).expect("claim");
            let unselected_fingerprint = request.durable_intent_fingerprint(&principal);
            request.candidate_context =
                Some(Box::new(TranscodeManager::candidate_context(&candidate)));
            let fingerprint = request.durable_intent_fingerprint(&principal);
            assert_ne!(
                fingerprint, unselected_fingerprint,
                "selected candidate binds intent"
            );
            let context = request
                .candidate_context
                .as_mut()
                .expect("selected candidate");
            context.catalog_query = Some(query.clone());
            context.canonical_caps = Some(caps.clone());
            context.planning_binding =
                Some(crate::media_pool::PlanningBinding::from_snapshot(&snapshot));
            assert_eq!(request.durable_intent_fingerprint(&principal), fingerprint);
            apply_plan_review(&mut request, review());
            normalize_catalog_selection(&mut request, 2160, true).expect("ordinary Remux");
            reconcile_request_audio(Some(&file), &mut request);
            let SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } = request.kind
            else {
                panic!("ordinary fallback must remain Copy");
            };
            assert_eq!(
                aac, expected_aac,
                "selected EAC3/offset determines execution, not raw AAC"
            );
            assert_eq!(
                (preserve_dolby_vision, convert_dolby_vision),
                match route {
                    "native" => (true, false),
                    "dv-declined" => (false, false),
                    _ => (true, true),
                }
            );
            let actual_tuple = (aac, preserve_dolby_vision, convert_dolby_vision);
            // The selected old418 sensitivity must fail HERE, after compiling
            // and executing real canonical reconciliation, not on helper absence.
            assert_eq!(
                query.copy_contract,
                Some(actual_tuple),
                "catalog Copy audio differs from canonical execution"
            );
            assert_eq!(
                catalog_digest,
                digest(
                    request.audio_index,
                    request.audio_offset_ms,
                    request.subtitle_burn,
                    actual_tuple
                )
            );
            assert_eq!(CandidateId::for_recipe_digest(catalog_digest), candidate.id);
            let before = serde_json::to_value(&request).expect("ordinary snapshot");
            if route == "converted-fallback" {
                let (trial, projected) =
                    TranscodeManager::processed_qualification_input(&snapshot, &request, 180)
                        .expect("converted input still qualifies");
                assert_eq!(trial.kind, SessionKind::Transcode { height: 180 });
                assert!(projected
                    .audio_delivery
                    .expect("encoded audio")
                    .is_encoded_vod_compatible());
                // A real preparation error before any producer: binding names
                // a source not present in this fixture's store. No device work.
                #[cfg(target_os = "linux")]
                {
                    let recovery = crate::transcode::SessionRecoveryIdentity {
                        principal: principal.clone(),
                        incarnation_id: "copy-audio-failure".into(),
                        recovery_epoch: String::new(),
                    };
                    let failure = state
                        .transcode
                        .prepare_processed_upgrade(
                            "copy-audio-failure",
                            &request,
                            &recovery,
                            false,
                            false,
                        )
                        .await
                        .err()
                        .expect("missing bound source must refuse preparation");
                    assert!(
                        failure.contains("candidate source missing"),
                        "actual failure: {failure}"
                    );
                }
            }
            assert_eq!(
                serde_json::to_value(&request).expect("fallback"),
                before,
                "declined/failed optional processing cannot mutate the ordinary Copy recipe"
            );
            assert!(request.dv_processing_destination.is_none());
        }
    }
    // No canonical audio claim preserves the old raw Copy contract.
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","present":["hdr10"]}],"audio":["aac"],"transports":["hls"]}"#,
    );
    for aac in [None, Some(false), Some(true)] {
        let body = CreateSession {
            processed_upgrade: None,
            copy: Some(true),
            aac,
            ..bare_create()
        };
        let query =
            body.selection_catalog_request(&file, &caps, body.reviewed_copy_scope(None), false);
        assert!(query.audio_claim.is_none());
        let mut request = body.into_request(file.id, 2160);
        let before = request.kind;
        reconcile_request_audio(Some(&file), &mut request);
        assert_eq!(request.kind, before);
        assert_eq!(
            query.copy_contract.expect("legacy Copy").0,
            aac == Some(true)
        );
    }
}

/// Caps that name no audio sinks judge the copy's selected track: an allowed
/// codec keeps the client's ask, a codec the caps or the copy's MP4 cannot take
/// converts, a missing selection maps nothing and converts nothing, and a claim
/// or a Transcode keeps its own resolution. The quality catalog's copy contract
/// names the same audio as the built request every time.
#[test]
fn claimless_copy_audio_converts_what_the_caps_or_copy_mp4_cannot_take() {
    use crate::transcode::SessionKind;
    let stream = |index, codec: &str, channels| plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index,
        codec: codec.into(),
        channels: Some(channels),
        sample_rate: Some(48_000),
        channel_layout: None,
        language: None,
        title: None,
        default: index == 1,
    };
    let mut file = dolby_vision_p7_file();
    file.audio_streams = vec![
        stream(1, "aac", 2),
        stream(3, "truehd", 6),
        stream(5, "eac3", 6),
        stream(7, "dts", 6),
    ];
    let caps = |audio: &str| {
        caps_v2(&format!(
            r#"{{"v":2,"video":[{{"codec":"hevc","present":["hdr10"]}}],"audio":{audio},"transports":["hls"]}}"#
        ))
    };
    for (audio, decoders, aac, expected) in [
        (None, r#"["aac"]"#, None, false),         // allowed first track
        (Some(1), r#"["aac"]"#, Some(true), true), // an ask is kept
        (Some(5), r#"["aac"]"#, None, true),       // decoder list refuses
        (Some(5), r#"["aac","eac3"]"#, Some(false), false), // passthrough
        (Some(3), r#"["aac","truehd"]"#, None, true), // copy MP4 refuses
        (Some(7), r#"["aac","dts"]"#, Some(false), false), // legacy DTS copy
        (Some(9), r#"["aac"]"#, None, false),      // selects no track
    ] {
        let caps = caps(decoders);
        let body = CreateSession {
            processed_upgrade: None,
            copy: Some(true),
            aac,
            audio,
            ..bare_create()
        };
        let query =
            body.selection_catalog_request(&file, &caps, body.reviewed_copy_scope(None), false);
        assert!(query.audio_claim.is_none());
        let mut request = body.into_request(file.id, 2160);
        reconcile_request_audio(Some(&file), &mut request);
        reconcile_claimless_copy_audio(
            Some(&file),
            Some(&plurx_core::playback::DeviceProfile::from_caps_v2(&caps)),
            &mut request,
        );
        let SessionKind::Copy { aac: built, .. } = request.kind else {
            panic!("a Copy request stays Copy");
        };
        assert_eq!(built, expected, "track {audio:?} with {decoders}");
        assert_eq!(
            query.copy_contract.expect("Copy contract").0,
            built,
            "the catalog names the audio the copy runs: track {audio:?} with {decoders}"
        );
    }
    // A claim resolves the full delivery; the claimless rule never overrides it.
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","present":["hdr10"]}],"audio":["aac"],"transports":["hls"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]}"#,
    );
    let profile = plurx_core::playback::DeviceProfile::from_caps_v2(&caps);
    let body = CreateSession {
        processed_upgrade: None,
        copy: Some(true),
        aac: Some(false),
        audio: Some(5),
        ..bare_create()
    };
    let mut request = body.into_request(file.id, 2160);
    request.audio_claim = plurx_core::playback::audio::AudioClaim::from_caps(&caps).expect("claim");
    assert!(request.audio_claim.is_some());
    let before = request.kind;
    reconcile_claimless_copy_audio(Some(&file), Some(&profile), &mut request);
    assert_eq!(
        request.kind, before,
        "a claim is left to reconcile_request_audio"
    );
    // A Transcode has no copied audio to judge.
    let body = CreateSession {
        processed_upgrade: None,
        audio: Some(3),
        ..bare_create()
    };
    let mut request = body.into_request(file.id, 1080);
    let before = request.kind;
    assert!(matches!(before, SessionKind::Transcode { .. }));
    reconcile_claimless_copy_audio(Some(&file), Some(&profile), &mut request);
    assert_eq!(request.kind, before);
}

#[test]
fn muxed_hls_copy_catalog_and_create_freeze_the_same_selected_audio() {
    use crate::transcode::{copy_candidate_recipe_digest, SessionKind};
    use plurx_core::domain::AudioStream;
    use plurx_core::playback::audio::{AudioClaim, AudioDelivery};

    let mut source = dolby_vision_p7_file();
    source.audio_streams = vec![
        AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            ..Default::default()
        },
        AudioStream {
            index: 3,
            codec: "truehd".into(),
            channels: Some(8),
            ..Default::default()
        },
        AudioStream {
            index: 5,
            codec: "dts".into(),
            channels: Some(6),
            ..Default::default()
        },
        AudioStream {
            index: 7,
            codec: "mlp".into(),
            channels: Some(6),
            ..Default::default()
        },
    ];
    let caps = caps_v2(
        r#"{"v":2,"audio":["aac","truehd","dts","mlp"],
        "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],
        "hls_audio_sample_entries":["mlpa","mp4a.A9"]}"#,
    );
    let profile = plurx_core::playback::DeviceProfile::from_caps_v2(&caps);
    let digest = |index, contract, delivery: Option<&AudioDelivery>| {
        copy_candidate_recipe_digest(
            &source,
            Some(index),
            0,
            None,
            contract,
            None,
            None,
            None,
            (3840, 2160),
            delivery,
        )
    };
    for (index, split, expected_aac, expected) in [
        (3, false, false, Some("truehd")),
        (5, false, false, Some("dts")),
        (7, false, true, None),
        // These caps name no audio output route, which a picture upgrade
        // requires, so asking for split does not cost the muxed copy.
        (3, true, false, Some("truehd")),
        (5, true, false, Some("dts")),
    ] {
        let body = CreateSession {
            copy: Some(true),
            audio: Some(index),
            split_audio: Some(split),
            ..bare_create()
        };
        let scope = body.reviewed_copy_scope(None);
        let catalog = body.selection_catalog_request(&source, &caps, scope, true);
        let mut request = body.into_request(source.id, 2160);
        request.audio_claim = catalog.audio_claim.as_ref().map(|claim| {
            serde_json::from_value::<AudioClaim>(
                serde_json::to_value(claim).expect("serialize audio claim"),
            )
            .expect("deserialize audio claim")
        });
        reconcile_request_audio(Some(&source), &mut request);
        reconcile_claimless_copy_audio(Some(&source), Some(&profile), &mut request);
        let SessionKind::Copy { aac, .. } = request.kind else {
            panic!("expected Copy")
        };
        let contract = catalog.copy_contract.expect("muxed copy contract");
        assert_eq!(contract.0, aac, "catalog for track {index}, split={split}");
        assert_eq!(aac, expected_aac, "AAC for track {index}, split={split}");
        assert_eq!(
            request
                .audio_delivery
                .as_ref()
                .and_then(AudioDelivery::muxed_fmp4_copy_codec),
            expected,
            "muxed copy claim for track {index}, split={split}",
        );
        let args = plurx_core::transcode::hls_copy_args_with_audio_delivery(
            &source,
            0.0,
            request.audio_index,
            aac,
            plurx_core::transcode::Pacing::unpaced(),
            plurx_core::transcode::CopyVideoOptions::new(false, false),
            0,
            "init.mp4",
            "output",
            request.audio_delivery.as_ref(),
        );
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-map", &format!("0:a:{index}?")]));
        assert_eq!(
            args.windows(2).any(|pair| pair == ["-c:a", "copy"]),
            !expected_aac,
        );
        assert_eq!(
            args.windows(2)
                .any(|pair| pair == ["-hls_segment_options", "strict=experimental"]),
            expected == Some("truehd"),
        );
        assert_eq!(
            digest(index, contract, None)
                == digest(index, contract, request.audio_delivery.as_ref()),
            expected.is_none(),
        );
        if let Some(codec) = expected {
            let claim = request.audio_claim.as_ref().expect("incumbent claim");
            let mut retained_caps = caps.clone();
            super::preparation::retain_prepared_audio_caps(
                &mut retained_caps,
                &request,
                claim,
                Some(index),
                0,
            );
            let replacement_claim = muxed_catalog_audio_claim(
                &source,
                &retained_caps,
                Some(index),
                0,
                false,
                Some((false, false)),
                false,
                false,
            )
            .expect("accepted caps")
            .expect("same-track muxed successor");
            assert_eq!(&replacement_claim, claim);
            assert!(retained_caps.audio.iter().any(|name| name == codec));
            let mut native_fel_caps = caps.clone();
            native_fel_caps.hls_hevc_sample_entries = Some(vec!["hev1".into()]);
            assert!(
                muxed_catalog_audio_claim(
                    &source,
                    &native_fel_caps,
                    Some(index),
                    0,
                    false,
                    Some((true, true)),
                    true,
                    false,
                )
                .expect("conversion caps")
                .is_none(),
                "possible native FEL keeps its audio policy"
            );
            super::preparation::retain_prepared_audio_caps(
                &mut retained_caps,
                &request,
                claim,
                Some(0),
                0,
            );
            assert!(!retained_caps.audio.iter().any(|name| name == codec));
        }
        if expected.is_some() {
            use plurx_core::playback::audio::{resolve_audio, AudioRoute};
            let mut persisted = request.clone();
            let encoded = resolve_audio(
                source
                    .audio_streams
                    .iter()
                    .find(|stream| stream.index == index),
                &profile,
                AudioRoute::RollingHls,
                0,
            );
            assert!(encoded.transcodes());
            persisted.seal_rolling_delivery(
                crate::transcode::RollingHlsLayout::FragmentedMuxedV1,
                SessionKind::Transcode { height: 720 },
                Some(encoded.clone()),
            );
            let recovered: crate::transcode::SessionRequest =
                serde_json::from_value(serde_json::to_value(persisted).expect("recipe JSON"))
                    .expect("reopen recipe");
            assert!(recovered.audio_claim.is_none());
            assert_eq!(recovered.audio_delivery, Some(encoded));
        }
        if expected.is_some() {
            request.kind = SessionKind::Transcode { height: 720 };
            request.audio_delivery = None;
            reconcile_request_audio(Some(&source), &mut request);
            assert!(
                request.audio_claim.is_none(),
                "marker-only claims leave no encoded wrapper"
            );
        }
    }
}

#[test]
fn preserved_dolby_vision_keeps_qualified_audio_when_split_is_preferred() {
    use plurx_core::domain::AudioStream;
    use plurx_core::playback::audio::AudioDelivery;

    let mut source = dolby_vision_p7_file();
    source.audio_streams = vec![
        AudioStream {
            index: 0,
            codec: "truehd".into(),
            channels: Some(8),
            sample_rate: Some(48_000),
            ..Default::default()
        },
        AudioStream {
            index: 1,
            codec: "ac3".into(),
            channels: Some(6),
            sample_rate: Some(48_000),
            ..Default::default()
        },
    ];
    let qualified = caps_v2(
        r#"{"v":2,"audio":["aac","truehd","ac3"],
        "containers":["mp4"],"transports":["hls","hls-split-av-v1"],"hls_hevc_sample_entries":["hvc1","hev1"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}],
        "hls_audio_sample_entries":["mlpa"]}"#,
    );
    for (entry, index, offset, preserve, copies) in [
        (true, 0, 0, true, true),
        (false, 0, 0, true, false),
        (true, 0, 30, true, false),
        (true, 1, 0, true, false),
        (true, 0, 0, false, false),
    ] {
        let mut caps = qualified.clone();
        if !entry {
            caps.hls_audio_sample_entries.clear();
        }
        let review = PlanReview {
            preserve_dolby_vision: preserve,
            dual_layer_as_copied: preserve,
            ..Default::default()
        };
        let body = CreateSession {
            copy: Some(true),
            caps: Some(caps.clone()),
            audio: Some(index),
            audio_offset_ms: Some(offset),
            transport: Some("mpv".into()),
            preserve_dolby_vision: Some(preserve),
            split_audio: None,
            ..bare_create()
        };
        let scope = body.reviewed_copy_scope(Some(&review));
        let catalog = body.selection_catalog_request(&source, &caps, scope, true);
        assert!(caps.plays_split_av());
        let preview = muxed_catalog_audio_claim(
            &source,
            &caps,
            Some(index),
            offset,
            true,
            scope,
            false,
            true,
        )
        .expect("valid caps");
        assert_eq!(preview, catalog.audio_claim);
        let mut request = body.into_request(source.id, 2160);
        request.audio_claim = catalog.audio_claim;
        apply_plan_review(&mut request, review);
        reconcile_request_audio(Some(&source), &mut request);
        assert_eq!(request.split_audio, !copies);
        assert_eq!(
            request
                .audio_delivery
                .as_ref()
                .and_then(AudioDelivery::muxed_fmp4_copy_codec),
            copies.then_some("truehd"),
        );
        if copies {
            assert_eq!(catalog.copy_contract, Some((false, true, false)));
            assert_eq!(request.kind.copy_contract(), catalog.copy_contract);
        }
    }
}

/// AC-4: preferring split audio must not cost a title the source audio its
/// muxed presentation carries. A title the split cannot carry keeps exactly
/// the claim and delivery of the same client without split, so its prepared,
/// split-refused and rolling deliveries all copy the source.
#[test]
fn split_preference_keeps_muxed_source_audio_a_split_cannot_carry() {
    use plurx_core::domain::AudioStream;
    use plurx_core::playback::audio::AudioDelivery;

    let caps = |split: bool, split_truehd: bool, hvc1: bool| {
        let caps = caps_v2(&format!(
            r#"{{"v":2,"audio":["aac","truehd","dts","eac3"],
            "audio_sinks":[{{"codec":"truehd","max_channels":8,"passthrough":true,
                "sample_rates_hz":[48000]}}],
            "containers":["mp4"],"transports":["hls"{}],"hls_hevc_sample_entries":[{}],
            "hls_audio_sample_entries":["mlpa","mp4a.A9"]{}}}"#,
            if split { r#","hls-split-av-v1""# } else { "" },
            if hvc1 {
                r#""hvc1","hev1""#
            } else {
                r#""hev1""#
            },
            if split_truehd {
                r#","hls_truehd_sample_entry":"mlpa""#
            } else {
                ""
            },
        ));
        assert_eq!(caps.plays_split_av(), split);
        caps
    };
    /// What the HDR10 base copy of the case's source can become.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Picture {
        NoDolbyVision,
        Upgrades,
        ProcessingOff,
        /// A base layer the processing does not support (HLG).
        UnsupportedBase,
        /// The client does not play the HEVC the processing encodes.
        ClientWithoutHvc1,
    }
    use Picture::*;
    for (video, codec, picture, split_truehd, stays_split) in [
        // Indexed split serves only AVC video.
        ("hevc", "truehd", NoDolbyVision, true, false),
        ("hevc", "dts", NoDolbyVision, true, false),
        // No split rendition carries DTS.
        ("h264", "dts", NoDolbyVision, true, false),
        // The prepared TrueHD rendition carries the same source bytes, for a
        // client that admits it. Only the media owner knows whether it is
        // ready, so the request offers the split and the muxed copy.
        ("h264", "truehd", NoDolbyVision, true, true),
        ("h264", "truehd", NoDolbyVision, false, false),
        // The split copy of a Dolby Vision base layer can have its picture
        // upgraded in place; audio never changes that decision.
        ("hevc", "truehd", Upgrades, true, true),
        ("hevc", "dts", Upgrades, true, true),
        // With no upgrade to follow, the split would only cost the source
        // audio.
        ("hevc", "truehd", ProcessingOff, true, false),
        ("hevc", "dts", ProcessingOff, true, false),
        ("hevc", "truehd", UnsupportedBase, true, false),
        ("hevc", "truehd", ClientWithoutHvc1, true, false),
    ] {
        let case = format!("{video}/{codec}, {picture:?}, split_truehd={split_truehd}");
        let dv_hdr_processing = picture != ProcessingOff;
        let mut source = dolby_vision_p7_file();
        match picture {
            NoDolbyVision => {
                source.dolby_vision = Default::default();
                source.hdr_format = None;
            }
            UnsupportedBase => {
                source.dolby_vision.profile = Some(8);
                source.dolby_vision.bl_compat_id = Some(4);
            }
            _ => {}
        }
        source.video_codec = Some(video.into());
        source.audio_streams = vec![AudioStream {
            index: 1,
            codec: codec.into(),
            channels: Some(8),
            sample_rate: Some(48_000),
            ..Default::default()
        }];
        // Several soundtracks: with one, the Linux player opts out itself.
        source.audio_streams.push(AudioStream {
            index: 2,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            ..Default::default()
        });
        let build = |split: bool| {
            let caps = caps(split, split_truehd, picture != ClientWithoutHvc1);
            let body = CreateSession {
                copy: Some(true),
                caps: Some(caps.clone()),
                audio: Some(1),
                transport: Some("mpv".into()),
                split_audio: None,
                ..bare_create()
            };
            let scope = body.reviewed_copy_scope(None);
            let catalog = body.selection_catalog_request(&source, &caps, scope, dv_hdr_processing);
            // `/decision` previews with the same resolver and must agree.
            let preview = muxed_catalog_audio_claim(
                &source,
                &caps,
                Some(1),
                0,
                split,
                Some((false, false)),
                false,
                dv_hdr_processing,
            )
            .expect("valid caps");
            assert_eq!(preview, catalog.audio_claim, "{case}");
            let mut request = body.into_request(source.id, 2160);
            request.audio_claim = catalog.audio_claim.clone();
            reconcile_request_audio(Some(&source), &mut request);
            assert_eq!(
                request.kind.copy_contract(),
                catalog.copy_contract,
                "{case}: the catalog and the built request agree"
            );
            request.prepare_vod_copy_layout();
            request
        };
        let (muxed, split) = (build(false), build(true));
        assert!(!muxed.split_audio, "{case}");
        assert_eq!(
            muxed
                .audio_delivery
                .as_ref()
                .and_then(AudioDelivery::muxed_fmp4_copy_codec),
            Some(codec),
            "{case}"
        );
        assert_eq!(split.split_audio, stays_split, "{case}");
        if stays_split && video == "h264" {
            assert_offers_split_and_muxed_copy(&source, &muxed, split, &case);
        } else if stays_split {
            assert!(split
                .audio_claim
                .as_ref()
                .is_none_or(|claim| claim.muxed_copy.is_none()));
        } else {
            assert_eq!(split.audio_claim, muxed.audio_claim, "{case}");
            assert_eq!(
                split.audio_delivery, muxed.audio_delivery,
                "{case}: split preference changed the delivered audio"
            );
            assert_eq!(split.vod_copy_layout, None, "{case}");
        }
    }
}

/// A request that offers both presentations never resolves an encode, and the
/// owner's answer leaves exactly the recipe of a request for that one alone.
fn assert_offers_split_and_muxed_copy(
    source: &MediaFile,
    muxed: &crate::transcode::SessionRequest,
    both: crate::transcode::SessionRequest,
    case: &str,
) {
    use crate::transcode::{VodCopyLayout, VodSoundtrackIdentity, VodSplitVideoIdentity};
    use plurx_core::playback::audio::AudioClaim;

    assert_eq!(both.vod_copy_layout, Some(VodCopyLayout::PendingV1));
    assert_eq!(both.audio_claim, muxed.audio_claim, "{case}");
    assert_eq!(both.audio_delivery, muxed.audio_delivery, "{case}");
    assert_eq!(both.kind, muxed.kind, "{case}");

    // The owner fell back: an ordinary muxed session.
    let mut fallback = both.clone();
    assert!(fallback.seal_vod_copy_layout(Some(VodCopyLayout::Muxed), true));
    settle_issued_split_audio(Some(source), &mut fallback);
    assert!(!fallback.split_audio, "{case}");
    assert_eq!(fallback.audio_claim, muxed.audio_claim, "{case}");
    assert_eq!(fallback.audio_delivery, muxed.audio_delivery, "{case}");

    // The owner issued the split: the recipe a split-only request leaves.
    let mut issued = both.clone();
    assert!(issued.seal_vod_copy_layout(
        Some(VodCopyLayout::SplitV1 {
            video: VodSplitVideoIdentity {
                rendition_id: "a".repeat(64),
                index_key: None,
            },
            soundtracks: vec![VodSoundtrackIdentity {
                source_index: 1,
                rendition_id: "b".repeat(64),
                init_id: "c".repeat(64),
                source_copy: true,
                prepared_truehd: Some(format!("thd1:{}:{}", "d".repeat(64), "e".repeat(64))),
            }],
        }),
        true,
    ));
    settle_issued_split_audio(Some(source), &mut issued);
    let mut split_only = both.clone();
    split_only.audio_claim = split_only
        .audio_claim
        .and_then(AudioClaim::without_muxed_copy);
    reconcile_request_audio(Some(source), &mut split_only);
    assert!(issued.split_audio, "{case}");
    assert!(issued.audio_claim.is_some(), "{case}");
    assert_eq!(issued.audio_claim, split_only.audio_claim, "{case}");
    assert_eq!(issued.audio_delivery, split_only.audio_delivery, "{case}");
    assert_eq!(issued.kind, split_only.kind, "{case}");

    // Without a private split attempt nothing could fall back to the copy.
    let mut unnegotiated = both;
    unnegotiated.vod_copy_layout = None;
    unnegotiated.retire_split_without_muxed_fallback();
    assert!(!unnegotiated.split_audio, "{case}");
    assert_eq!(unnegotiated.audio_delivery, muxed.audio_delivery, "{case}");
}

/// The create path takes the saved choice from the planning snapshot it
/// already holds, and keeps the split where it has none to ask.
#[tokio::test]
async fn create_keeps_source_audio_when_dolby_vision_processing_is_off() {
    use plurx_core::domain::AudioStream;
    use plurx_core::playback::audio::AudioDelivery;
    use plurx_core::store::keys::DV_HDR_PROCESSING;

    let state = resolver_state();
    let mut source = dolby_vision_p7_file();
    source.audio_streams = ["truehd", "aac"]
        .into_iter()
        .zip(1..)
        .map(|(codec, index)| AudioStream {
            index,
            codec: codec.into(),
            channels: Some(if codec == "aac" { 2 } else { 8 }),
            sample_rate: Some(48_000),
            ..Default::default()
        })
        .collect();
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"present":["sdr","pq"]}],
        "audio":["aac","truehd"],"containers":["mp4"],"transports":["hls","hls-split-av-v1"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}],
        "hls_hevc_sample_entries":["hvc1"],"hls_audio_sample_entries":["mlpa"]}"#,
    );
    for (setting, splits) in [
        (Some(None), false),
        (Some(Some("0")), false),
        (Some(Some("1")), true),
        (None, true),
    ] {
        let snapshot = setting.map(|value| plurx_core::store::PlaybackPlanningSnapshot {
            file: source.clone(),
            probe_json: None,
            settings: value
                .map(|value| (DV_HDR_PROCESSING.to_owned(), value.to_owned()))
                .into_iter()
                .collect(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: None,
        });
        let resolved = resolve_plan(
            PlanInputs {
                snapshot: snapshot.as_ref(),
                state: &state,
                user_id: 7,
                file_id: source.id,
                source: Some(&source),
                network_prior: None,
                network_identity: None,
                incumbent_receipt: None,
            },
            None,
            CreateSession {
                playback_id: "dolby-vision-base-copy".into(),
                caps: Some(caps.clone()),
                copy: Some(true),
                quality_auto: Some(false),
                audio: Some(1),
                transport: Some("mpv".into()),
                ..bare_create()
            },
        )
        .await
        .expect("plan");
        assert_eq!(resolved.request.split_audio, splits, "{setting:?}");
        assert_eq!(
            resolved
                .request
                .audio_delivery
                .as_ref()
                .and_then(AudioDelivery::muxed_fmp4_copy_codec),
            (!splits).then_some("truehd"),
            "{setting:?}"
        );
    }
}

#[test]
fn dolby_vision_conversion_preserves_qualified_audio_on_muxed_hls() {
    let mut source = dolby_vision_p7_file();
    source.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        codec: "truehd".into(),
        channels: Some(8),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    let qualified = caps_v2(
        r#"{"v":2,"audio":["aac"],
        "transports":["hls","hls-split-av-v1"],"hls_hevc_sample_entries":["hvc1"],
        "hls_audio_sample_entries":["mlpa"],"hls_audio_sinks":[{
            "codec":"truehd","max_channels":8,"passthrough":true,"sample_rates_hz":[48000]
        }]}"#,
    );
    let mut unqualified = qualified.clone();
    unqualified.hls_audio_sinks[0].max_channels = 6;
    let mut native_fel = qualified.clone();
    native_fel.hls_hevc_sample_entries = Some(vec!["hvc1".into(), "hev1".into()]);
    // A client that predates the ordinary split token keeps the legacy
    // native FEL rule, which does not consult the split flag.
    let mut tokenless = native_fel.clone();
    tokenless.transports = vec!["hls".into()];
    assert!(!tokenless.plays_split_av());

    // (caps, transport, quality_auto, split_audio, offset, native FEL, copies)
    for (caps, transport, quality_auto, split_audio, offset_ms, native, copies) in [
        (qualified.clone(), None, None, None, 0, false, true),
        (qualified, None, None, None, 80, false, false),
        (unqualified, None, None, None, 0, false, false),
        // The worker starts native FEL only on an effective native transport.
        (native_fel.clone(), None, None, None, 0, false, true),
        (
            native_fel.clone(),
            Some("Native"),
            None,
            None,
            0,
            false,
            true,
        ),
        (native_fel.clone(), Some("mpv"), None, None, 0, false, true),
        (
            native_fel.clone(),
            Some("native"),
            None,
            None,
            0,
            true,
            false,
        ),
        (
            native_fel.clone(),
            Some("native"),
            None,
            Some(true),
            0,
            true,
            false,
        ),
        // A split-capable client's explicit muxed retry.
        (
            native_fel.clone(),
            Some("native"),
            None,
            Some(false),
            0,
            false,
            true,
        ),
        // A manual quality start is never native FEL.
        (
            native_fel,
            Some("native"),
            Some(false),
            None,
            0,
            false,
            true,
        ),
        (
            tokenless.clone(),
            Some("native"),
            None,
            None,
            0,
            true,
            false,
        ),
        (
            tokenless.clone(),
            Some("native"),
            None,
            Some(false),
            0,
            true,
            false,
        ),
        (tokenless, Some("native"), Some(false), None, 0, false, true),
    ] {
        let case = format!(
            "{transport:?} auto={quality_auto:?} split={split_audio:?} \
            offset={offset_ms} split_token={}",
            caps.plays_split_av()
        );
        let review = PlanReview {
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            ..Default::default()
        };
        let body = CreateSession {
            copy: Some(true),
            caps: Some(caps.clone()),
            audio: Some(0),
            audio_offset_ms: Some(offset_ms),
            transport: transport.map(str::to_owned),
            quality_auto,
            split_audio,
            ..bare_create()
        };
        let scope = body.reviewed_copy_scope(Some(&review));
        let catalog = body.selection_catalog_request(&source, &caps, scope, false);
        assert_eq!(catalog.copy_contract, Some((!copies, true, true)), "{case}");
        if quality_auto.is_none() && split_audio.is_none() {
            // The decision preview asks for the automatic default start and
            // reads an omitted transport as possibly native (stream.rs).
            let decision_claim = muxed_catalog_audio_claim(
                &source,
                &caps,
                Some(0),
                offset_ms,
                caps.plays_split_av(),
                scope,
                crate::transcode::native_fel_eligible(
                    &caps,
                    Some(transport.unwrap_or("native")),
                    true,
                    caps.plays_split_av(),
                ),
                false,
            )
            .expect("valid audio caps");
            if transport.is_some() || !caps.accepts_in_band_hevc_hls() {
                assert_eq!(decision_claim, catalog.audio_claim, "{case}");
            }
            // The preview never promises a copy that create does not plan.
            assert!(
                decision_claim
                    .as_ref()
                    .and_then(|claim| claim.muxed_copy.as_ref())
                    .is_none()
                    || catalog
                        .audio_claim
                        .as_ref()
                        .and_then(|claim| claim.muxed_copy.as_ref())
                        .is_some(),
                "{case}",
            );
        }
        let split_requested = split_audio.unwrap_or_else(|| caps.plays_split_av());
        let mut request = body.into_request(source.id, 2160);
        request.audio_claim = catalog.audio_claim;
        apply_plan_review(&mut request, review);
        reconcile_request_audio(Some(&source), &mut request);
        reconcile_claimless_copy_audio(
            Some(&source),
            Some(&plurx_core::playback::DeviceProfile::from_caps_v2(&caps)),
            &mut request,
        );
        assert_eq!(
            request.kind.copy_contract(),
            catalog.copy_contract,
            "{case}"
        );
        assert_eq!(request.split_audio, split_requested && !copies, "{case}");
        // The worker's own admission, on the reconciled request, agrees with
        // the carrier planning chose.
        assert_eq!(
            crate::transcode::native_fel_eligible(
                &caps,
                request.transport.as_deref(),
                request.automatic,
                request.split_audio,
            ),
            native,
            "{case}",
        );
        assert_eq!(
            request
                .audio_delivery
                .as_ref()
                .and_then(plurx_core::playback::audio::AudioDelivery::muxed_fmp4_copy_codec,),
            copies.then_some("truehd"),
            "{case}",
        );
    }
}

#[test]
fn muxed_hls_fingerprint_uses_client_evidence_before_track_resolution() {
    use plurx_core::playback_principal::PlaybackPrincipal;
    let principal = PlaybackPrincipal::LocalUser { user_id: 1 };
    let caps = caps_v2(
        r#"{"v":2,"audio":["aac","truehd","dts"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}],
        "hls_audio_sample_entries":["mlpa","mp4a.A9"]}"#,
    );
    let make_body = |caps| CreateSession {
        copy: Some(true),
        preserve_dolby_vision: Some(true),
        caps: Some(caps),
        transport: Some("native".into()),
        ..bare_create()
    };
    let before = make_body(caps.clone())
        .muxed_audio_intent()
        .expect("client authority");
    let mut equivalent = caps.clone();
    equivalent.hls_audio_sample_entries.reverse();
    equivalent.audio.reverse();
    assert_eq!(
        make_body(equivalent).muxed_audio_intent(),
        Some(before.clone())
    );

    let mut request = make_body(caps.clone()).into_request(7, 2160);
    request.audio_claim = plurx_core::playback::audio::AudioClaim::from_caps(&caps)
        .expect("valid ordinary audio capabilities");
    request.audio_index = Some(0);
    let fingerprint =
        request.durable_intent_fingerprint_with_muxed_audio(&principal, None, &before);
    request.audio_index = Some(4);
    assert_eq!(
        request.durable_intent_fingerprint_with_muxed_audio(&principal, None, &before),
        fingerprint,
        "the same default-track request survives a changed source selection",
    );
    assert_ne!(
        request.durable_intent_fingerprint_with_muxed_audio(&principal, Some(4), &before),
        fingerprint,
        "a different client track choice remains a different intent",
    );
    let mut carrier_caps = caps.clone();
    carrier_caps.hls_hevc_sample_entries = Some(vec!["hvc1".into()]);
    assert_eq!(
        make_body(carrier_caps.clone()).muxed_audio_intent(),
        Some(before)
    );
    carrier_caps.hls_hevc_sample_entries = Some(vec!["hvc1".into(), "hev1".into()]);
    let native_fel = make_body(carrier_caps.clone())
        .muxed_audio_intent()
        .expect("native FEL authority");
    assert_ne!(
        request.durable_intent_fingerprint_with_muxed_audio(&principal, None, &native_fel),
        fingerprint,
        "an in-band HEVC claim can change which soundtrack carrier is used",
    );
    carrier_caps.hls_hevc_sample_entries = Some(vec!["hev1".into(), "hvc1".into()]);
    assert_eq!(
        make_body(carrier_caps).muxed_audio_intent(),
        Some(native_fel)
    );
    let mut changed = caps;
    changed.audio.retain(|codec| codec != "truehd");
    let changed = make_body(changed)
        .muxed_audio_intent()
        .expect("changed authority");
    assert_ne!(
        request.durable_intent_fingerprint_with_muxed_audio(&principal, None, &changed),
        fingerprint,
    );
    assert!(CreateSession {
        copy: Some(true),
        ..bare_create()
    }
    .muxed_audio_intent()
    .is_none());
}

/// Compare actual emitted IDs across decision discovery (no retained Copy
/// contract) and create discovery, not two digests of a manufactured tuple.
#[tokio::test]
async fn ordinary_decision_and_create_catalogs_share_selected_audio_identity() {
    use crate::transcode::{Presentation, TranscodeManager};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};

    plurx_core::testfixtures::require_ffmpeg();
    let state = resolver_state();
    let dir = crate::test_tempdir().expect("catalog source");
    let path = dir.path().join("source.mkv");
    // Copy catalog discovery binds source identity without demuxing it. The
    // selected Remux shape below skips unrelated Encode plan/source scans.
    std::fs::write(&path, b"catalog source identity fixture").expect("source");
    let metadata = std::fs::metadata(&path).expect("source metadata");
    let mut first_selection = None;
    for (
        label,
        default_codec,
        alternate_codec,
        selected,
        offset,
        channels,
        rate,
        decoder,
        expected,
    ) in [
        (
            "alternate_ac3",
            "dts",
            "ac3",
            Some(7),
            0,
            6,
            48_000,
            true,
            false,
        ),
        (
            "alternate_dts",
            "ac3",
            "dts",
            Some(7),
            0,
            6,
            48_000,
            true,
            true,
        ),
        ("offset", "dts", "ac3", Some(7), 175, 6, 48_000, true, true),
        (
            "sink_channels",
            "aac",
            "ac3",
            Some(7),
            0,
            2,
            48_000,
            false,
            true,
        ),
        (
            "sink_rate",
            "aac",
            "ac3",
            Some(7),
            0,
            6,
            96_000,
            false,
            true,
        ),
        ("default_dts", "dts", "ac3", None, 0, 6, 48_000, true, true),
    ] {
        let mut file = staged_source_file();
        file.path = path.clone();
        file.size = metadata.len() as i64;
        file.mtime = metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs() as i64;
        file.audio_streams = vec![
            plurx_core::domain::AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 0,
                codec: default_codec.into(),
                channels: Some(6),
                sample_rate: Some(48_000),
                channel_layout: Some("5.1".into()),
                language: None,
                title: None,
                default: true,
            },
            plurx_core::domain::AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 7,
                codec: alternate_codec.into(),
                channels: Some(6),
                sample_rate: Some(rate),
                channel_layout: Some("5.1".into()),
                language: None,
                title: None,
                default: false,
            },
        ];
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2, "video":[{"codec":"h264","present":["sdr"],"max_height":2160}],
            "containers":["mp4"],"transports":["progressive","hls"],
            "audio":if decoder { vec!["aac","ac3"] } else { vec!["aac"] },
            "audio_sinks":[
                {"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
                {"codec":"ac3","max_channels":channels,"sample_rates_hz":[48000],"passthrough":true}
            ]
        }))
        .expect("caps");
        let snapshot = plurx_core::store::PlaybackPlanningSnapshot {
            file: file.clone(),
            probe_json: None,
            settings: Default::default(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: None,
        };
        let mut body = CreateSession {
            processed_upgrade: None,
            copy: Some(true),
            audio: selected,
            audio_offset_ms: Some(offset),
            caps: Some(caps.clone()),
            ..bare_create()
        };
        body.audio = TranscodeManager::candidate_audio_from_snapshot(&snapshot, body.audio);
        let query =
            body.selection_catalog_request(&file, &caps, body.reviewed_copy_scope(None), false);
        assert_eq!(
            query.copy_contract.expect("Copy contract").0,
            expected,
            "{label}"
        );
        let selector = QualityCandidate {
            id: CandidateId::for_recipe_digest([0; 32]),
            recipe_digest: [0; 32],
            route: CandidateRoute::Remux,
            planned_codec: None,
            processed_dv: false,
            normalized_geometry: true,
            width: 3840,
            height: 2160,
            target_height: 2160,
            average_bps: None,
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        };
        let decision = state
            .transcode
            .quality_catalog_from_snapshot_progress(
                &snapshot,
                &caps,
                body.audio,
                offset,
                None,
                Presentation::Vod,
                None,
                None,
                None,
                None,
                Some(&selector),
            )
            .await;
        let creation = state
            .transcode
            .quality_catalog_from_snapshot_progress(
                &snapshot,
                &caps,
                query.audio_index,
                query.audio_offset_ms,
                query.subtitle_burn,
                Presentation::Vod,
                query.copy_contract,
                None,
                query.audio_claim.as_ref(),
                None,
                Some(&selector),
            )
            .await;
        let advertised = decision
            .candidates_for_test()
            .iter()
            .find(|row| row.route == CandidateRoute::Remux)
            .unwrap_or_else(|| {
                panic!(
                    "{label}: decision Copy absent: {:?}",
                    decision.selected_unavailable_for_test()
                )
            });
        let created = creation
            .candidates_for_test()
            .iter()
            .find(|row| row.route == CandidateRoute::Remux)
            .unwrap_or_else(|| {
                panic!(
                    "{label}: create Copy absent: {:?}",
                    creation.selected_unavailable_for_test()
                )
            });
        assert!(
            advertised.identity_matches() && advertised.playable(),
            "{label}"
        );
        assert!(created.identity_matches() && created.playable(), "{label}");
        assert_eq!(
            advertised.id, created.id,
            "{label}: decision advertised another audio recipe"
        );
        assert_eq!(advertised.recipe_digest, created.recipe_digest, "{label}");
        let mut request = body.into_request(file.id, 2160);
        request.audio_claim = query.audio_claim.clone();
        reconcile_request_audio(Some(&file), &mut request);
        let crate::transcode::SessionKind::Copy { aac, .. } = request.kind else {
            panic!("{label}: expected Copy");
        };
        assert_eq!(aac, expected, "{label}: execution audio differs");
        if label == "alternate_ac3" {
            first_selection = Some(advertised.id);
        }
        if label == "default_dts" {
            let stale = first_selection.expect("alternate candidate");
            assert_ne!(stale, created.id);
            assert!(
                creation
                    .candidates_for_test()
                    .iter()
                    .all(|row| row.id != stale),
                "a different selected audio ID must not alias the current catalog"
            );
        }
    }
}

/// macOS compiles its source parser after the server is already serving. A
/// title whose scan needs that parser has no Encode rung until it is ready,
/// which must read as "ask again": the empty catalog used to count as complete,
/// so the create answered a final `candidate_encode_route_unavailable`.
#[tokio::test]
async fn a_catalog_waiting_for_probe_discovery_is_incomplete_not_a_refusal() {
    use plurxd_media_core::system_info::{DecodeProbeBinding, SystemInfo};
    let (binding, discoverer) = DecodeProbeBinding::discovering();
    let root = crate::test_temp_path(format!("plurx-discovering-{}", uuid::Uuid::new_v4()));
    let store: std::sync::Arc<dyn plurx_core::store::Store> =
        std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let state = crate::test_state::new(
        "test".to_owned(),
        std::sync::Arc::clone(&store),
        crate::state::Dirs {
            artwork: root.join("artwork"),
            transcode: root.join("transcode"),
            cache: root.join("cache"),
            subs: root.join("subs"),
            runtime_cache: root.join("runtime"),
            renditions: root.join("renditions"),
        },
        "test-node".to_owned(),
        Default::default(),
        SystemInfo {
            decode_probe_identity: binding,
            ..Default::default()
        },
        std::sync::Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "discovering".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "HEVC with no recorded scan".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = plurx_core::scan::probe::parse_probe_json(&serde_json::json!({
        "format":{"duration":"12.0"},"streams":[{
            "index":0,"codec_type":"video","codec_name":"hevc","profile":"Main",
            "width":1920,"height":1080,"pix_fmt":"yuv420p","sample_aspect_ratio":"1:1",
            "avg_frame_rate":"24/1","r_frame_rate":"24/1","color_transfer":"bt709",
            "color_primaries":"bt709","color_space":"bt709","color_range":"tv"
        }]
    }));
    let file_id = store
        .upsert_file(item, "/library/unscanned-hevc.mp4", 100, 1, &probe)
        .await
        .expect("file");
    let request = crate::media_pool::QualityCatalogRequest {
        audio_claim: None,
        audio_delivery: None,
        file_id,
        source_size: 100,
        source_mtime: 1,
        caps: serde_json::from_value(serde_json::json!({
            "v":2,"containers":["mp4"],"transports":["hls"],
            "video":[{"codec":"h264","present":["sdr"]}]
        }))
        .expect("caps"),
        copy_contract: None,
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_burn: None,
        presentation: crate::transcode::Presentation::Vod,
    };
    // The caller's own deadline is far away, so only the resolver's bound on
    // waiting for discovery can end this first read.
    let resolve = || {
        crate::media_pool::local_quality_catalog(
            &state,
            &request,
            tokio::time::Instant::now() + Duration::from_secs(30),
            crate::media_pool::CatalogSource::Quorum(None),
        )
    };
    let encodes = |result: &crate::media_pool::QualityCatalogResult| {
        result
            .candidates
            .iter()
            .filter(|row| {
                row.candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
            })
            .count()
    };
    let waiting = resolve().await;
    assert_eq!(encodes(&waiting), 0, "fixture: the scan is not known yet");
    assert!(!waiting.complete, "an unfinished catalog is not a verdict");
    assert_eq!(
        waiting.causes,
        vec![crate::media_pool::CatalogCause::LocalDeadline]
    );

    // Discovery settles (here: as failed, which plans from stored facts).
    discoverer.complete(Err(
        crate::decode_facts::DecodePlanFallbackReason::ProbeFailed,
    ));
    let settled = resolve().await;
    assert!(settled.complete, "{:?}", settled.causes);
    assert!(encodes(&settled) > 0, "the same request now has a route");
}

#[tokio::test]
async fn expired_catalog_budget_refuses_before_validation_or_source_work() {
    let state = resolver_state();
    let request = crate::media_pool::QualityCatalogRequest {
        audio_claim: None,
        audio_delivery: None,
        file_id: -1,
        source_size: -1,
        source_mtime: -1,
        caps: Default::default(),
        copy_contract: None,
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_burn: None,
        presentation: crate::transcode::Presentation::Vod,
    };
    let outcome = crate::media_pool::local_quality_catalog(
        &state,
        &request,
        tokio::time::Instant::now(),
        crate::media_pool::CatalogSource::Quorum(None),
    )
    .await;
    assert!(!outcome.complete);
    assert!(outcome.candidates.is_empty());
    assert_eq!(
        outcome.causes,
        vec![crate::media_pool::CatalogCause::LocalDeadline]
    );
    let invalid = crate::media_pool::local_quality_catalog(
        &state,
        &request,
        tokio::time::Instant::now() + Duration::from_secs(1),
        crate::media_pool::CatalogSource::Quorum(None),
    )
    .await;
    assert!(matches!(
        invalid.causes.as_slice(),
        [crate::media_pool::CatalogCause::RequestInvalid(_)]
    ));
}

/// The prepared-owner lookup runs inside a VOD prime whose deadline is the
/// whole 45 s prime budget. Its catalog is the same work ordinary create bounds
/// as one 2 s stage, so a stalled admission read must cost that stage, not the
/// prime: passing the prime deadline straight through held a stuck read for
/// the full 45 s and left nothing of the budget for the attachment itself.
#[tokio::test]
async fn prepared_owner_catalog_is_bounded_by_the_create_stage_not_the_prime() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let state = resolver_state();
    state.cluster.test_fence().validation_set_ready(true).await;
    let digest = [0x5a; 32];
    let candidate = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Encode,
        planned_codec: None,
        normalized_geometry: false,
        width: 1920,
        height: 1080,
        target_height: 1080,
        average_bps: None,
        peak_bps: None,
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let remote = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: Some(1),
        candidate_catalog: Some(crate::media_sessions::CandidateCatalogContext {
            caps: serde_json::from_value(serde_json::json!({
                "v": 2, "video": [{"codec": "h264", "present": ["sdr"]}],
                "audio": ["aac"], "containers": ["mp4"], "transports": ["hls"]
            }))
            .expect("valid caps"),
            candidate: candidate.clone(),
            binding: crate::media_pool::PlanningBinding {
                generation: 1,
                source_digest: "0".repeat(64),
            },
            catalog_query: None,
        }),
        candidate_id: Some(candidate.id),
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: uuid::Uuid::new_v4().to_string(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
        source_size: 4_096,
        source_mtime: 1_700_000_000,
        typeless_playlist: false,
        library_channel: None,
        request: staged_candidate_request(),
    };
    // Every `accepting_new_media` read now waits: the catalog cannot finish.
    let held = state
        .cluster
        .test_fence()
        .hold_planned_outage_reads_for_test()
        .await;
    let started = tokio::time::Instant::now();
    let owner = tokio::time::timeout(
        Duration::from_secs(10),
        crate::media_pool::prepared_vod_owner(
            &state,
            &remote,
            started + super::preparation::PREPARATION_PRIME_BUDGET,
        ),
    )
    .await
    .expect("the lookup answers within its create-stage bound, not the 45 s prime budget");
    let elapsed = started.elapsed();
    drop(held);
    assert!(owner.is_none(), "a stalled catalog is a conservative miss");
    assert!(
        elapsed >= Duration::from_secs(1),
        "the lookup must reach the held admission read, answered in {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "bounded like create's 2 s catalog stage, took {elapsed:?}"
    );
}

#[tokio::test]
async fn required_legacy_auto_discovery_reports_overflow_but_copy_and_manual_survive() {
    let state = resolver_state();
    let source = staged_source_file();
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2, "video": (0..65).map(|_| serde_json::json!({"codec":"h264", "present":["sdr"]})).collect::<Vec<_>>(),
            "audio":["aac"], "containers":["mp4"], "transports":["hls"]
        })).expect("legacy caps");
    for (auto, copy, height, expected) in [
        (true, false, None, StatusCode::BAD_REQUEST),
        (false, false, Some(1440), StatusCode::BAD_REQUEST),
        (false, false, Some(720), StatusCode::OK),
        (true, true, None, StatusCode::OK),
    ] {
        let body = CreateSession {
            processed_upgrade: None,
            playback_id: "legacy-catalog-contract".into(),
            caps: Some(caps.clone()),
            quality_auto: Some(auto),
            copy: Some(copy),
            height,
            ..bare_create()
        };
        let result = resolve_plan(
            PlanInputs {
                snapshot: None,
                state: &state,
                user_id: 1,
                file_id: source.id,
                source: Some(&source),
                network_prior: None,
                network_identity: None,
                incumbent_receipt: None,
            },
            None,
            body,
        )
        .await;
        assert_eq!(
            result
                .map(|_| StatusCode::OK)
                .unwrap_or_else(|error| error.into_response().status()),
            expected
        );
    }
}

#[tokio::test]
async fn local_worker_preserves_request_accounting_and_remaining_budget() {
    let state = resolver_state();
    let counts = plurx_core::store::HttpStoreOperationCounts::default();
    let budget = crate::media_pool::CreateStartupBudget::new(2_000);
    let parent_deadline = crate::media_pool::create_stage_deadline(Duration::from_secs(10));
    plurx_core::store::scope_http_store_operations(
        counts.clone(),
        budget.scope(async {
            let store = Arc::clone(&state.store);
            crate::media_pool::spawn_create_worker(async move {
                store.watch_state(1, 1).await.expect("worker read");
                assert!(
                    crate::media_pool::create_stage_deadline(Duration::from_secs(50))
                        < parent_deadline
                );
            })
            .await
            .expect("owned worker");
            let store = Arc::clone(&state.store);
            tokio::spawn(async move {
                store
                    .watch_state(1, 1)
                    .await
                    .expect("unrelated background read");
            })
            .await
            .expect("background task");
        }),
    )
    .await;
    assert_eq!(
        counts.watch_reads(),
        1,
        "only the owned critical-path read belongs to the request"
    );
}

#[tokio::test]
async fn manual_and_copy_preparation_retain_a_request_local_catalog() {
    let state = resolver_state();
    let source = staged_source_file();
    let route = crate::media_sessions::takeover_eligible_route(
        "old",
        "00000000-0000-4000-8000-0000000000a1",
    );
    let mut predecessor = staged_predecessor_recipe(&route);
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160}],"audio":["eac3"],"containers":["mkv","mp4"],"transports":["hls"]}"#,
    );
    predecessor.decoder_caps = Some(
        crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
            .expect("decoder evidence"),
    );
    for quality in [
        crate::playback_control::QualitySelection::Original,
        crate::playback_control::QualitySelection::Manual { height: 720 },
    ] {
        let selection = crate::playback_control::ClientSelection {
            quality,
            audio_track: None,
            subtitle: crate::playback_control::SubtitleSelection {
                mode: crate::playback_control::SubtitleMode::Off,
                track: None,
            },
            audio_offset_ms: 0,
            codec: crate::playback_control::CodecPolicy::Auto,
            dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
        };
        let request = plan_preparation_candidate(
            &state,
            &predecessor,
            Some(&caps),
            None,
            &selection,
            &source,
            1080,
        )
        .await
        .expect("ordinary successor plan");
        assert!(request.candidate_context.is_none());
        let catalog = request
            .quality_catalog
            .as_ref()
            .expect("optional canonical ladder is retained independently");
        assert!(
            !catalog.complete,
            "missing source is incomplete, not proof of an empty ladder"
        );
    }
}

#[test]
fn sharing_resource_validator_accepts_actual_master_and_subtitle_generators() {
    use plurx_core::sharing_resources::{validate_sharing_playlist, SharingHlsResource};
    let mut file = hls_file(vec![
        SubtitleStream {
            index: 0,
            codec: "subrip".into(),
            language: Some("eng".into()),
            title: Some("English \\ commentary, \"quoted\"".into()),
            default: true,
            forced: false,
            hearing_impaired: true,
        },
        SubtitleStream {
            index: 1,
            codec: "webvtt".into(),
            language: Some("jpn".into()),
            title: Some("日本語".into()),
            default: false,
            forced: true,
            hearing_impaired: false,
        },
    ]);
    let master_resource = SharingHlsResource::parse("master.m3u8").expect("master resource");
    for range in [None, Some("hdr10"), Some("hlg"), Some("dolby_vision")] {
        file.hdr = range.map(str::to_owned);
        for context in [
            sdr_context(),
            hls_context("hvc1.2.4.L153.B0,mp4a.40.2", Some("dvh1.08.06/db1p")),
        ] {
            for selected in [None, Some(0), Some(1)] {
                let master =
                    master_playlist_with(&file, selected, &context, MasterRungs::default());
                validate_sharing_playlist(&master_resource, master.as_bytes())
                    .expect("actual master keeps supported metadata and relative resource URIs");
                for diagnostic in [
                    "video-only",
                    "video-only-codecs",
                    "video-only-range",
                    "video-only-hdr",
                ] {
                    let master =
                        master_playlist_diagnostic(&file, selected, &context, Some(diagnostic));
                    validate_sharing_playlist(&master_resource, master.as_bytes())
                        .expect("actual diagnostic master");
                }
            }
        }
    }
    let subtitle_resource =
        SharingHlsResource::parse("subs/1/index.m3u8").expect("captured subtitle track");
    for video in ["#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:100000\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:5.125,\nseg100000.ts\n",
            "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:5\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:5.125,\nseg00005.m4s\n#EXT-X-ENDLIST\n"] {
            let subtitles=subtitle_media_playlist(video.as_bytes());
            validate_sharing_playlist(&subtitle_resource,subtitles.as_bytes()).expect("actual subtitle timeline generator");
        }
    let unsafe_uri="#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"safe literal \\ metadata\",URI=\"subs\\0\\index.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nindex.m3u8\n";
    assert!(
        validate_sharing_playlist(&master_resource, unsafe_uri.as_bytes()).is_err(),
        "metadata backslashes never admit a URI separator"
    );
}

#[test]
fn finite_auto_hevc_preference_preserves_shape_evidence_and_explicit_choice() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let avc = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest([1; 32]),
        recipe_digest: [1; 32],
        route: CandidateRoute::Encode,
        planned_codec: Some("h264".into()),
        normalized_geometry: true,
        width: 1920,
        height: 1080,
        target_height: 1080,
        average_bps: Some(8_000_000),
        peak_bps: Some(12_000_000),
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: false,
    };
    let mut hevc = avc.clone();
    hevc.id = CandidateId::for_recipe_digest([2; 32]);
    hevc.recipe_digest = [2; 32];
    hevc.planned_codec = Some("hevc".into());
    let catalog = vec![avc.clone(), hevc.clone()];
    assert_eq!(
        prefer_equivalent_hevc(Some(&catalog[0]), &catalog, true).map(|row| row.id),
        Some(hevc.id)
    );
    assert_eq!(
        prefer_equivalent_hevc(Some(&catalog[0]), &catalog, false).map(|row| row.id),
        Some(avc.id),
        "disabled preference or explicit identity retains its row"
    );
    for restriction in 0..7 {
        let mut chosen = avc.clone();
        let mut alternative = hevc.clone();
        match restriction {
            0 => chosen.complete_cache = true,
            1 => chosen.sustainable = true,
            2 => alternative.height = 720,
            3 => alternative.grade = plurx_core::transcode::OutputGrade::Hdr10,
            4 => alternative.decoder_compatible = false,
            5 => {
                chosen.grade = plurx_core::transcode::OutputGrade::Hdr10;
                alternative.grade = plurx_core::transcode::OutputGrade::Hdr10;
                alternative.processed_dv = true;
            }
            _ => alternative.peak_bps = Some(20_000_000),
        };
        let rows = vec![chosen, alternative];
        assert_eq!(
            prefer_equivalent_hevc(Some(&rows[0]), &rows, true).map(|row| row.id),
            Some(avc.id)
        );
    }
    let mut original = avc;
    original.route = CandidateRoute::Remux;
    assert_eq!(
        prefer_equivalent_hevc(Some(&original), &catalog, true).map(|row| row.id),
        Some(original.id)
    );
    let mut caps: plurx_core::playback::DeviceCaps=serde_json::from_value(serde_json::json!({"v":2,"hls_hevc_sample_entries":["hvc1"],"transports":["hls"],"containers":["mp4"],"video":[{"codec":"hevc","profiles":["main"],"present":["sdr"]}]})).expect("caps");
    assert!(explicit_hls_hevc_claim(&caps));
    caps.hls_hevc_sample_entries = None;
    caps.progressive_hevc_sample_entries = Some(vec!["hvc1".into()]);
    assert!(!explicit_hls_hevc_claim(&caps));
}

#[test]
fn subtitle_playlist_keeps_takeover_and_sliding_discontinuity_epochs() {
    for (video, expected) in [
        ("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:42\n#EXT-X-DISCONTINUITY-SEQUENCE:3\n#EXT-X-DISCONTINUITY\n#EXTINF:6.0,\nseg00042.m4s\n",
         "#EXT-X-DISCONTINUITY-SEQUENCE:3\n#EXT-X-DISCONTINUITY\n#EXTINF:6.000000,\nseg00042.vtt\n"),
        ("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:43\n#EXT-X-DISCONTINUITY-SEQUENCE:4\n#EXTINF:6.0,\nseg00043.m4s\n",
         "#EXT-X-DISCONTINUITY-SEQUENCE:4\n#EXTINF:6.000000,\nseg00043.vtt\n"),
        ("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6.0,\nseg00000.m4s\n#EXT-X-DISCONTINUITY\n#EXTINF:6.0,\nseg00001.m4s\n#EXT-X-ENDLIST\n",
         "seg00000.vtt\n#EXT-X-DISCONTINUITY\n#EXTINF:6.000000,\nseg00001.vtt\n#EXT-X-ENDLIST\n"),
    ] {
        let subtitles = subtitle_media_playlist(video.as_bytes());
        assert!(subtitles.contains(expected), "{subtitles}");
        assert_eq!(subtitles.matches("#EXT-X-DISCONTINUITY\n").count(),
                   video.matches("#EXT-X-DISCONTINUITY\n").count());
    }
}

#[tokio::test]
async fn legacy_manual_to_auto_preparation_binds_a_real_non_upgrading_candidate() {
    prepare_catalog_test_encoder().await;
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let state = resolver_state();
    // Start below the ordinary cold Auto rung so loss of the bootstrap ceiling
    // would cause a real upgrade, without assuming unmeasured1080p production.
    let incumbent_height = 360;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Auto bootstrap".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Auto bootstrap".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = state.store.upsert_file(item, "/media/bootstrap.mkv", 4096, 1, &ProbeResult {
        container: Some("mkv".into()), video_codec: Some("h264".into()), width: Some(1920), height: Some(1080), bit_depth: Some(8),
        audio_streams: vec![plurx_core::domain::AudioStream { profile: None, stream_id: None, sample_entry: None, commentary: false, descriptions: false, index: 0, codec: "aac".into(), channels: Some(2), sample_rate: Some(48000), channel_layout: Some("stereo".into()), language: None, title: None, default: true }],
        raw_json: Some(serde_json::json!({"streams":[{"index":0,"codec_type":"video","codec_name":"h264","profile":"High","width":1920,"height":1080,"pix_fmt":"yuv420p","sample_aspect_ratio":"1:1","r_frame_rate":"24/1","avg_frame_rate":"24/1"},{"index":1,"codec_type":"audio","codec_name":"aac","channels":2,"channel_layout":"stereo","sample_rate":"48000"}]}).to_string()), ..Default::default()
    }).await.expect("file");
    let source = state
        .store
        .get_file(id)
        .await
        .expect("read")
        .expect("source");
    let route = crate::media_sessions::takeover_eligible_route(
        "bootstrap-old",
        "00000000-0000-4000-8000-0000000000a1",
    );
    let mut predecessor = staged_predecessor_recipe(&route);
    predecessor.request.file_id = id;
    predecessor.request.automatic = false;
    predecessor.request.kind = crate::transcode::SessionKind::Transcode {
        height: incumbent_height,
    };
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160}],"audio":["aac"],"containers":["mkv","mp4"],"transports":["hls"],"display":{"presentation_target":{"width_px":2436,"height_px":1125,"revision":1}}}"#,
    );
    predecessor.decoder_caps = Some(
        crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1).expect("decoder"),
    );
    let selection = crate::playback_control::ClientSelection {
        quality: crate::playback_control::QualitySelection::Auto {
            height: None,
            candidate_id: None,
        },
        audio_track: None,
        subtitle: crate::playback_control::SubtitleSelection {
            mode: crate::playback_control::SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
        codec: crate::playback_control::CodecPolicy::Auto,
        dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
    };
    let ordinary = resolve_plan(
        PlanInputs {
            snapshot: None,
            state: &state,
            user_id: 1,
            file_id: id,
            source: Some(&source),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        None,
        CreateSession {
            processed_upgrade: None,
            playback_id: "ordinary-auto".into(),
            quality_auto: Some(true),
            copy: Some(false),
            caps: Some(caps.clone()),
            ..bare_create()
        },
    )
    .await
    .expect("unbounded ordinary Auto");
    assert!(
        ordinary.height > incumbent_height,
        "the ordinary Auto control must be a genuine upgrade over the incumbent"
    );
    // The control decoder snapshot has no sink facts. Only the accepted
    // initial playback claim supplies audio authority during a quality replan.
    let mut initial_caps = caps.clone();
    initial_caps.audio_sinks = vec![plurx_core::playback::AudioSink {
        limits: None,
        evidence: None,
        codec: "aac".into(),
        max_channels: 2,
        passthrough: false,
        sample_rates_hz: vec![48000],
    }];
    let claim = plurx_core::playback::audio::AudioClaim::from_caps(&initial_caps)
        .expect("valid initial audio sinks")
        .expect("actual initial claim");
    assert!(caps.audio_sinks.is_empty());
    predecessor.request.audio_claim = Some(claim.clone());
    predecessor.request.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        source.audio_streams.first(),
        &claim.profile(),
        plurx_core::playback::audio::AudioRoute::EncodedVod,
        0,
    ));
    let request = plan_preparation_candidate(
        &state,
        &predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        incumbent_height,
    )
    .await
    .expect("authoritative bootstrap");
    assert_eq!(
        request.audio_claim.as_ref(),
        Some(&claim),
        "replanning retains the accepted audio authority"
    );
    assert_eq!(
        request.audio_delivery.as_ref(),
        predecessor.request.audio_delivery.as_ref(),
        "the actual output audio recipe remains unchanged"
    );
    assert!(
        request
            .audio_delivery
            .as_ref()
            .and_then(|audio| audio.presentation_identity())
            .is_some(),
        "the fixture exercises real AAC output, not an absent audio track"
    );
    assert!(request.automatic);
    let context = request
        .candidate_context
        .as_ref()
        .expect("actual route binding");
    assert!(
        request
            .quality_catalog
            .as_ref()
            .expect("canonical catalog")
            .candidates
            .iter()
            .any(|entry| i64::from(entry.candidate.target_height) > incumbent_height),
        "the bootstrap ceiling never erases later upgrade candidates"
    );
    let selected = request
        .quality_catalog
        .as_ref()
        .expect("canonical catalog")
        .candidates
        .iter()
        .find(|entry| entry.candidate.id == context.candidate_id)
        .expect("bound catalog identity");
    assert!(selected.candidate.identity_matches());
    assert!(
        i64::from(selected.candidate.height) <= incumbent_height
            && i64::from(selected.candidate.target_height) <= incumbent_height,
        "a manual body is not upgrade proof"
    );
    assert_eq!(context.recipe_digest, selected.candidate.recipe_digest);
    assert_eq!(
        plurx_core::playback::audio::AudioClaim::from_caps(
            context
                .canonical_caps
                .as_ref()
                .expect("actual planned caps")
        )
        .expect("valid context audio"),
        Some(claim.clone())
    );
    let mut no_claim = predecessor.clone();
    no_claim.request.audio_claim = None;
    no_claim.request.audio_delivery = None;
    let unattributed = plan_preparation_candidate(
        &state,
        &no_claim,
        Some(&caps),
        None,
        &selection,
        &source,
        incumbent_height,
    )
    .await
    .expect("legacy no-claim route");
    assert!(
        unattributed.audio_claim.is_none(),
        "a video snapshot never fabricates an audio claim"
    );
    let mut invalid_claim = predecessor.clone();
    invalid_claim
        .request
        .audio_claim
        .as_mut()
        .expect("claim")
        .sinks[0]
        .max_channels = 0;
    assert!(
        plan_preparation_candidate(
            &state,
            &invalid_claim,
            Some(&caps),
            None,
            &selection,
            &source,
            incumbent_height
        )
        .await
        .is_err(),
        "invalid retained audio authority is refused"
    );
    assert!(
        predecessor.candidate_id.is_none(),
        "the incumbent remains honestly unattributed"
    );
    predecessor.request.presentation = crate::transcode::Presentation::Live;
    assert!(
        plan_preparation_candidate(
            &state,
            &predecessor,
            Some(&caps),
            None,
            &selection,
            &source,
            incumbent_height
        )
        .await
        .is_err(),
        "a VOD candidate identity cannot authorize rolling bytes"
    );
}

#[test]
fn manual_auto_bootstrap_requires_actual_safe_dispatchable_output_identity() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let row = |node: &str, seed: u8, height, partial| crate::media_pool::WorkerQualityCandidate {
        node_id: node.into(),
        binding: None,
        partial,
        dispatch_supported: true,
        candidate: QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest([seed; 32]),
            recipe_digest: [seed; 32],
            route: CandidateRoute::Encode,
            planned_codec: None,
            normalized_geometry: true,
            width: 1280,
            height,
            target_height: height,
            average_bps: None,
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        },
    };
    let local = row("local", 1, 720, true);
    let mut forged = local.clone();
    forged.candidate.recipe_digest = [11; 32];
    let mut incompatible = local.clone();
    incompatible.candidate.decoder_compatible = false;
    let mut larger_actual = local.clone();
    larger_actual.candidate.height = 1080;
    let mut larger_rung = local.clone();
    larger_rung.candidate.target_height = 1080;
    let mut cold = local.clone();
    cold.candidate.sustainable = false;
    assert_eq!(preparation_catalog_workers(&[cold.clone()],"local",true,Some(720)).len(),1,"unknown production may stage a bounded first attachment, without claiming sustainable proof");
    assert!(
        !cold.candidate.playable(),
        "bootstrap admission does not manufacture measured production"
    );
    let ordinary_cold = cold.candidate.clone();
    assert!(
        auto_bootstrap_encode_fallback(std::slice::from_ref(&ordinary_cold), 720).is_some(),
        "ordinary first-window admission needs no fabricated production proof"
    );
    let mut processed_cold = ordinary_cold.clone();
    processed_cold.processed_dv = true;
    processed_cold.grade = plurx_core::transcode::OutputGrade::Hdr10;
    processed_cold.planned_codec = Some("hevc".into());
    assert!(
        auto_bootstrap_encode_fallback(std::slice::from_ref(&processed_cold), 720).is_none(),
        "a descriptive processed recipe cannot borrow ordinary cold admission"
    );
    let mut processed = processed_cold.clone();
    processed.sustainable = true;
    assert!(
        auto_bootstrap_encode_fallback(std::slice::from_ref(&processed), 720).is_some(),
        "qualified executable processed output can stage within the ceiling"
    );
    let mut processed_sdr = processed.clone();
    processed_sdr.grade = plurx_core::transcode::OutputGrade::Sdr;
    assert!(
        auto_bootstrap_encode_fallback(std::slice::from_ref(&processed_sdr), 720)
            .is_some_and(|candidate| candidate.grade == plurx_core::transcode::OutputGrade::Sdr),
        "qualified processed SDR can stage without acquiring an HDR grade"
    );
    let mut wrong_codec = processed.clone();
    wrong_codec.planned_codec = Some("h264".into());
    for refused in [processed_cold, wrong_codec] {
        assert!(auto_bootstrap_encode_fallback(std::slice::from_ref(&refused), 720).is_none());
        let mixed = [refused, ordinary_cold.clone()];
        assert!(
            auto_bootstrap_encode_fallback(&mixed, 720)
                .is_some_and(|candidate| !candidate.processed_dv),
            "stale processed hints cannot replace a usable ordinary bootstrap"
        );
    }
    assert!(
        auto_bootstrap_encode_fallback(std::slice::from_ref(&processed), 480).is_none(),
        "processed output never escapes the actual bootstrap height ceiling"
    );
    let mut zero_geometry = local.clone();
    zero_geometry.candidate.width = 0;
    let mut parser_only = local.clone();
    parser_only.dispatch_supported = false;
    assert!(
        preparation_catalog_workers(
            &[
                forged,
                incompatible,
                larger_actual,
                larger_rung,
                zero_geometry,
                parser_only
            ],
            "local",
            true,
            Some(720)
        )
        .is_empty(),
        "bounded bootstrap rejects invalid identity/decoder/raster/rung/work admission"
    );
    let foreign = row("foreign", 2, 720, true);
    let high_complete = row("foreign", 3, 1080, false);
    let workers = [local.clone(), foreign, high_complete];
    let bootstrap = preparation_catalog_workers(&workers, "local", true, Some(720));
    assert_eq!(bootstrap.len(), 1);
    assert_eq!(bootstrap[0].candidate.id, local.candidate.id);
    assert!(
        preparation_catalog_workers(&workers, "local", false, Some(720)).is_empty(),
        "named routes never borrow partial admission"
    );
    assert_eq!(
        preparation_catalog_workers(&workers, "local", true, None).len(),
        1,
        "ordinary complete1080 excludes partial rows"
    );
    let mut complete = local.clone();
    complete.partial = false;
    assert_eq!(
        preparation_catalog_workers(&[local, complete], "local", true, Some(720)).len(),
        1,
        "a fitting complete route suppresses partial fallback"
    );
}

#[test]
fn acquisition_query_preserves_integer_offsets_and_legacy_relay_wire_shape() {
    let query = Query::<PlaylistQuery>::try_from_uri(
        &"/index.m3u8?acquisition_start_ms=296065&native=1"
            .parse()
            .expect("uri"),
    )
    .expect("integer query")
    .0;
    assert_eq!(query.acquisition_start_ms, Some(296_065));
    assert_eq!(query.native, Some(1));
    let absent = Query::<PlaylistQuery>::try_from_uri(&"/index.m3u8".parse().expect("uri"))
        .expect("legacy query")
        .0;
    assert!(absent.acquisition_start_ms.is_none());
    let invalid = Query::<PlaylistQuery>::try_from_uri(
        &"/index.m3u8?acquisition_start_ms=-1".parse().expect("uri"),
    )
    .expect("offset validation belongs to frozen rendition")
    .0;
    assert_eq!(invalid.acquisition_start_ms, Some(-1));
    for value in ["NaN", "1.5", "9223372036854775808"] {
        assert!(Query::<PlaylistQuery>::try_from_uri(
            &format!("/index.m3u8?acquisition_start_ms={value}")
                .parse()
                .expect("uri"),
        )
        .is_err());
    }
    #[derive(serde::Deserialize)]
    #[serde(tag = "resource", rename_all = "snake_case", deny_unknown_fields)]
    enum LegacyResource {
        Playlist {
            native: Option<u8>,
            subtitle: Option<i64>,
        },
    }
    let resource = RelayResource::Playlist {
        native: query.native,
        subtitle: query.subtitle,
        acquisition_start_ms: None,
    };
    let wire = serde_json::to_value(resource).expect("legacy wire");
    assert!(wire.get("acquisition_start_ms").is_none());
    let LegacyResource::Playlist { native, subtitle } =
        serde_json::from_value(wire).expect("old strict peer accepts original envelope");
    assert_eq!(native, Some(1));
    assert_eq!(subtitle, None);
}

#[test]
fn acquisition_relay_sends_extension_only_to_proven_peer() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "resource", rename_all = "snake_case", deny_unknown_fields)]
    enum LegacyResource {
        Playlist {
            native: Option<u8>,
            subtitle: Option<i64>,
        },
    }
    let resource = RelayResource::Playlist {
        native: None,
        subtitle: Some(2),
        acquisition_start_ms: Some(296_065),
    };
    let legacy =
        serde_json::to_value(resource.for_acquisition_peer(false)).expect("legacy serialization");
    assert!(legacy.get("acquisition_start_ms").is_none());
    let LegacyResource::Playlist { native, subtitle } =
        serde_json::from_value(legacy.clone()).expect("old peer accepts original shape");
    assert_eq!(native, None);
    assert_eq!(subtitle, Some(2));
    let restored: RelayResource =
        serde_json::from_value(legacy).expect("new peer accepts absent field");
    assert!(matches!(
        restored,
        RelayResource::Playlist {
            acquisition_start_ms: None,
            ..
        }
    ));
    let updated = serde_json::to_value(resource.for_acquisition_peer(true))
        .expect("negotiated serialization");
    assert_eq!(updated["acquisition_start_ms"], 296_065);
    assert!(
        serde_json::from_value::<LegacyResource>(updated.clone()).is_err(),
        "must never send extension to an old strict peer"
    );
    assert!(matches!(
        serde_json::from_value::<RelayResource>(updated).expect("updated owner"),
        RelayResource::Playlist {
            acquisition_start_ms: Some(296_065),
            ..
        }
    ));
}

mod delivered_plan_note_tests {
    use super::*;
    use crate::transcode::{SessionRequest, TranscodeManager};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::playback::caps::DisplayCaps;
    use plurx_core::scan::dv_title::{
        DvTitleStats, MasteringPrimaries, TitleConstant, PROBE_FIELD, SCHEMA,
    };

    fn qualified_request() -> (SessionRequest, SessionRequest, String) {
        let mut ordinary = staged_candidate_request();
        let stats = DvTitleStats {
            schema: SCHEMA,
            complete: true,
            decoded_frames: 2,
            valid_l1_frames: 2,
            missing_l1_frames: 0,
            invalid_l1_frames: 0,
            max_l1_pq: Some(4095),
            mastering_luminance: TitleConstant::Unknown,
            mastering_primaries: TitleConstant::Consistent(MasteringPrimaries {
                index: 0,
                custom_xy: None,
            }),
            el_kind: plurx_core::scan::dv_title::TitleConstant::Unknown,
        };
        let probe = serde_json::json!({PROBE_FIELD: stats}).to_string();
        let (target, note) = TranscodeManager::display_target_policy(
            true,
            Some(&DisplayCaps {
                hdr: true,
                max_nits: Some(1600),
                ..Default::default()
            }),
            Some(&probe),
        )
        .expect("eligible display policy");
        assert_eq!(target.expect("frozen target").nits(), 1600);
        let note = note.expect("target explanation");
        let candidate = QualityCandidate {
            id: CandidateId::for_recipe_digest([0x16; 32]),
            recipe_digest: [0x16; 32],
            route: CandidateRoute::Encode,
            planned_codec: Some("hevc".into()),
            processed_dv: true,
            normalized_geometry: true,
            width: 1920,
            height: 1080,
            target_height: 1080,
            average_bps: Some(8_000_000),
            peak_bps: Some(12_000_000),
            grade: plurx_core::transcode::OutputGrade::Hdr10,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        };
        let ordinary_candidate = QualityCandidate {
            id: CandidateId::for_recipe_digest([0x0a; 32]),
            recipe_digest: [0x0a; 32],
            processed_dv: false,
            ..candidate.clone()
        };
        ordinary.candidate_context = Some(Box::new(TranscodeManager::candidate_context(
            &ordinary_candidate,
        )));
        let mut context = TranscodeManager::candidate_context(&candidate);
        context.set_display_target_for_test(target);
        context.display_target_note = Some(note.clone());
        context.ordinary_request = Some(Box::new(ordinary.clone()));
        let mut processed = ordinary.clone();
        processed.candidate_context = Some(Box::new(context));
        (ordinary, processed, note)
    }

    #[test]
    fn admission_refusal_does_not_publish_qualified_display_target_notes() {
        let (ordinary, processed, target_note) = qualified_request();
        let initial = vec!["ordinary negotiated plan".to_owned()];
        // Control: the very same qualified request reports targeting when it
        // is the delivered request, proving this is not blanket suppression.
        assert_eq!(
            delivered_plan_notes(initial.clone(), &processed),
            vec![initial[0].clone(), target_note]
        );
        // Recovery/link/catalog admission left the ordinary request selected.
        let mut declined = initial;
        declined.push(processing_declined_note(
            "Auto link evidence rejects the candidate",
        ));
        assert_eq!(delivered_plan_notes(declined.clone(), &ordinary), declined);
        assert!(
            !ordinary
                .candidate_context
                .as_ref()
                .expect("ordinary candidate")
                .selected_candidate
                .processed_dv
        );
    }

    #[test]
    fn dispatch_degradation_does_not_publish_adopted_display_target_notes() {
        let (_, processed, target_note) = qualified_request();
        let context = processed
            .candidate_context
            .as_ref()
            .expect("qualified context");
        let frozen = context.display_target_for_test();
        // Dispatch restores the exact ordinary request retained by qualification.
        let delivered = context
            .ordinary_request
            .as_deref()
            .expect("ordinary fallback");
        let declined = vec![processing_declined_note("prepared processing unavailable")];
        assert_eq!(delivered_plan_notes(declined.clone(), delivered), declined);
        assert_eq!(
            delivered_plan_notes(Vec::new(), &processed),
            vec![target_note]
        );
        assert_eq!(
            context.display_target_for_test(),
            frozen,
            "reporting cannot change the target"
        );
    }

    #[test]
    fn processed_delivery_keeps_master_grade_display_explanations() {
        let (_, mut processed, _) = qualified_request();
        let context = processed
            .candidate_context
            .as_mut()
            .expect("qualified context");
        context.set_display_target_for_test(None);
        let explanation = "display peak unavailable; the master grade is sent".to_owned();
        context.display_target_note = Some(explanation.clone());
        let notes = vec!["ordinary negotiated plan".to_owned()];
        assert_eq!(
            delivered_plan_notes(notes.clone(), &processed),
            vec![notes[0].clone(), explanation]
        );
    }
}

/// Same carrier shape as an Android processed-session recovery: a fresh Auto
/// plan may see an ordinary Copy row, but this request can execute Encode.
#[tokio::test]
async fn auto_transcode_selects_an_executable_route_before_normalization() {
    prepare_catalog_test_encoder().await;
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::playback::candidate::CandidateRoute;
    let state = resolver_state();
    let source_dir = crate::test_tempdir().expect("source dir");
    let source_path = source_dir.path().join("auto-carrier.mkv");
    std::fs::write(&source_path, [0_u8; 4096]).expect("source bytes for descriptor identity");
    let source_mtime = std::fs::metadata(&source_path)
        .expect("source metadata")
        .modified()
        .expect("source mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("source epoch")
        .as_secs() as i64;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Auto carrier".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Auto carrier".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = state.store.upsert_file(item,source_path.to_str().expect("source path"),4096,source_mtime,&ProbeResult {
        container:Some("mkv".into()),video_codec:Some("h264".into()),width:Some(1920),height:Some(1080),bit_depth:Some(8),
        audio_streams:vec![plurx_core::domain::AudioStream { profile: None, stream_id: None, sample_entry: None, commentary: false, descriptions: false, index:1,codec:"aac".into(),channels:Some(2),sample_rate:Some(48000),channel_layout:Some("stereo".into()),language:None,title:None,default:true }],
        raw_json:Some(serde_json::json!({"streams":[{"index":0,"codec_type":"video","codec_name":"h264","profile":"High","width":1920,"height":1080,"pix_fmt":"yuv420p","sample_aspect_ratio":"1:1","r_frame_rate":"24/1","avg_frame_rate":"24/1"},{"index":1,"codec_type":"audio","codec_name":"aac","channels":2,"channel_layout":"stereo","sample_rate":"48000"}]}).to_string()),..Default::default()
    }).await.expect("file");
    let source = state
        .store
        .get_file(id)
        .await
        .expect("source read")
        .expect("source");
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","profiles":["high"],"present":["sdr"],"max_width":3840,"max_height":2160,"max_frame_rate":{"numerator":60,"denominator":1}}],"audio":["aac"],"containers":["mkv","mp4"],"transports":["hls"],"display":{"presentation_target":{"width_px":2436,"height_px":1125,"revision":1}}}"#,
    );
    for copy in [None, Some(false), Some(true)] {
        let result = resolve_plan(
            PlanInputs {
                snapshot: None,
                state: &state,
                user_id: 1,
                file_id: id,
                source: Some(&source),
                network_prior: None,
                network_identity: None,
                incumbent_receipt: None,
            },
            None,
            CreateSession {
                processed_upgrade: None,
                playback_id: "auto-carrier".into(),
                quality_auto: Some(true),
                copy,
                caps: Some(caps.clone()),
                ..bare_create()
            },
        )
        .await
        .expect("selection chooses a carrier it can execute");
        if copy == Some(true) {
            assert!(
                matches!(
                    result.request.kind,
                    crate::transcode::SessionKind::Copy { .. }
                ),
                "explicit Copy remains Copy"
            );
        } else {
            let catalog = result.quality_catalog.as_ref().expect("negotiated catalog");
            assert!(
                catalog
                    .candidates
                    .iter()
                    .any(|entry| entry.candidate.route == CandidateRoute::Remux),
                "fixture offers an ordinary Copy row"
            );
            assert!(
                catalog
                    .candidates
                    .iter()
                    .any(|entry| entry.candidate.route == CandidateRoute::Encode),
                "fixture also offers Encode"
            );
            assert_eq!(result.candidate_route, Some(CandidateRoute::Encode));
            assert!(matches!(
                result.request.kind,
                crate::transcode::SessionKind::Transcode { .. }
            ));
        }
    }
}

#[tokio::test]
async fn qualified_auto_copy_rebinds_the_incumbent_with_muxed_hls() {
    use super::preparation;
    use crate::playback_control::{
        ClientSelection, CodecPolicy, DynamicRangePolicy, QualitySelection, SubtitleMode,
        SubtitleSelection,
    };
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::playback::candidate::CandidateRoute;

    prepare_catalog_test_encoder().await;
    let state = resolver_state();
    let dir = crate::test_tempdir().expect("source dir");
    let path = dir.path().join("ordinary.mkv");
    std::fs::write(&path, [0_u8; 4096]).expect("candidate source");
    let mtime = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Qualified copy".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Qualified copy".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = state
        .store
        .upsert_file(
            item,
            path.to_str().expect("source path"),
            4096,
            mtime,
            &ProbeResult {
                container: Some("mkv".into()),
                video_codec: Some("h264".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(8),
                raw_json: Some(
                    serde_json::json!({"streams":[{
                        "index":0,"codec_type":"video","codec_name":"h264","profile":"High",
                        "width":3840,"height":2160,"pix_fmt":"yuv420p","sample_aspect_ratio":"1:1",
                        "avg_frame_rate":"24/1","r_frame_rate":"24/1"
                    }]})
                    .to_string(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let source = state
        .store
        .get_file(id)
        .await
        .expect("read")
        .expect("source");
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160}],
        "audio":["aac"],"containers":["mp4"],"transports":["hls"]}"#,
    );
    let create = CreateSession {
        playback_id: "qualified-auto-copy".into(),
        quality_auto: Some(true),
        copy: Some(true),
        height: Some(2160),
        caps: Some(caps.clone()),
        presentation: Some("vod".into()),
        transport: Some("native".into()),
        ..bare_create()
    };
    let query =
        create.selection_catalog_request(&source, &caps, create.reviewed_copy_scope(None), false);
    let catalog = state
        .media_pool
        .quality_catalog(&state, query.clone())
        .await;
    let row = catalog
        .candidates
        .iter()
        .find(|row| {
            row.node_id == state.node_id
                && row.candidate.route == CandidateRoute::Remux
                && row.candidate.target_height == 2160
                && row.candidate.playable()
        })
        .expect("ordinary copy row");
    let candidate = &row.candidate;
    let mut route = crate::media_sessions::takeover_eligible_route(
        "qualified-muxed",
        "00000000-0000-4000-8000-0000000000a1",
    );
    route.owner_node_id = state.node_id.clone();
    let mut predecessor = staged_predecessor_recipe(&route);
    predecessor.source_mtime = mtime;
    predecessor.request = create.into_request(id, 2160);
    reconcile_request_audio(Some(&source), &mut predecessor.request);
    predecessor.candidate_id = Some(candidate.id);
    predecessor.candidate_catalog = Some(crate::media_sessions::CandidateCatalogContext {
        catalog_query: Some(query),
        candidate: candidate.clone(),
        caps: caps.clone(),
        binding: row.binding.clone().expect("authoritative copy binding"),
    });
    predecessor.decoder_caps = Some(
        crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
            .expect("retained playback decoder"),
    );
    route.recipe_json = serde_json::to_string(&predecessor).expect("durable worker recipe");
    route.response_json = serde_json::json!({"planning_caps":caps}).to_string();
    let predecessor: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("parse durable route");
    assert!(predecessor.request.candidate_context.is_none());
    let delivered =
        crate::media_sessions::effective_selection_from_recipe(&predecessor, 2160, None);
    let mut selection = ClientSelection {
        quality: QualitySelection::Auto {
            height: None,
            candidate_id: None,
        },
        codec: CodecPolicy::Auto,
        dynamic_range: DynamicRangePolicy::Auto,
        audio_track: None,
        subtitle: SubtitleSelection {
            mode: SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
    };
    let fresh = preparation::replan_qualified_upgrade(
        &state,
        &route,
        &predecessor,
        &selection,
        &delivered,
        None,
        &source,
        2160,
    )
    .await
    .unwrap_or_else(|error| match error {
        preparation::QualifiedUpgradeReplanError::Retry => panic!("candidate unavailable"),
        preparation::QualifiedUpgradeReplanError::Terminal(reason) => panic!("{reason}"),
    });
    let bound = fresh
        .candidate_context
        .expect("fresh copy binding after qualification");
    assert_eq!(bound.candidate_id, candidate.id);
    assert_eq!(bound.recipe_digest, candidate.recipe_digest);
    assert_eq!(
        fresh.kind.copy_contract(),
        predecessor.request.kind.copy_contract()
    );
    assert_eq!(fresh.transport, predecessor.request.transport);
    selection.quality = QualitySelection::Auto {
        height: Some(2160),
        candidate_id: Some(
            plurx_core::playback::candidate::CandidateId::for_recipe_digest([17; 32]),
        ),
    };
    assert!(matches!(
        preparation::replan_qualified_upgrade(
            &state,
            &route,
            &predecessor,
            &selection,
            &delivered,
            None,
            &source,
            2160,
        )
        .await,
        Err(preparation::QualifiedUpgradeReplanError::Terminal(_))
    ));
}

/// A channel create records its purpose before placement, then the worker
/// seals its VOD or rolling layout and retained output into the recipe, and
/// activation admits a channel session only against the exact recipe bound to
/// its claim. Recording only the pre-seal recipe refused every such tune with
/// "session ownership could not be prepared". Source pin: the sealed recipe is
/// bound after its last rewrite and before the activation is built.
#[test]
fn a_library_channel_binds_its_sealed_recipe_before_activation() {
    let body = include_str!("../create.rs")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        // rustfmt adds a trailing comma when it wraps a call; the pin is about order.
        .replace(",)", ")");
    let bind = |stage: &str| {
        format!("record_channel_session_recipe(&state,user.id,&request_claim_id,&incarnation_id,&recipe_json,RecipeStage::{stage}).await?;")
    };
    let early = body
        .find(&bind("Purpose"))
        .expect("the purpose is recorded before placement");
    let placement = body
        .find("letplacement_deadline=crate::media_pool::create_stage_deadline(START_DEADLINE);")
        .expect("placement");
    assert!(
        early < placement,
        "the purpose is durable before any producer attaches"
    );
    let sealed = body
        .rfind("recipe_json=selected.selected_recipe_json.clone();")
        .expect("the last recipe rewrite");
    let rebind = body[sealed..]
        .find(&bind("Sealed"))
        .map(|at| sealed + at)
        .expect("the sealed recipe is bound to the claim after its last rewrite");
    let activation = body
        .find("letactivation=MediaSessionActivation{")
        .expect("the activation");
    assert!(sealed < rebind && rebind < activation);
}

/// Agatha All Along on a 1080 decoder: Auto's height is the 2160 source
/// height (clamped only to the encode ceiling), the 2160 rung is decoder
/// incompatible, and no compatible rung is cached or proven sustainable yet,
/// so `select_quality_candidate` names nothing. The fallback takes the highest
/// compatible rung below rather than refusing `candidate_decoder_incompatible`,
/// and still refuses when no rung at any height is compatible.
#[test]
fn auto_fallback_takes_the_highest_decoder_compatible_rung_below_an_incompatible_source_height() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let row = |height: u32, compatible: bool| {
        let digest = [(height / 8) as u8; 32];
        QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Encode,
            planned_codec: None,
            normalized_geometry: true,
            width: height * 16 / 9,
            height,
            target_height: height,
            average_bps: None,
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: compatible,
            complete_cache: false,
            sustainable: false,
        }
    };
    let catalog = vec![row(2160, false), row(1080, true), row(720, true)];
    assert!(
        catalog.iter().all(|row| !row.playable()),
        "fixture: no row is cached or proven sustainable"
    );
    let aspect = plurx_core::playback::geometry::DisplayAspect::from_source(
        3840,
        2160,
        Some((1, 1)),
        Some(0),
    )
    .expect("aspect");
    assert!(
        plurx_core::playback::candidate::select_quality_candidate(&catalog, aspect, None, None)
            .is_none(),
        "fixture: the shared policy names nothing"
    );
    assert_eq!(
        auto_encode_fallback(&catalog, None, 2160).map(|picked| picked.target_height),
        Some(1080)
    );
    // The same through the narrowed path: the un-narrowed catalog is only
    // consulted when the narrowed one holds nothing at or below the height.
    assert_eq!(
        auto_encode_fallback(&catalog, Some(catalog.as_slice()), 2160)
            .map(|picked| picked.target_height),
        Some(1080)
    );
    let none_compatible = vec![row(2160, false), row(1080, false), row(720, false)];
    assert!(auto_encode_fallback(&none_compatible, None, 2160).is_none());
}

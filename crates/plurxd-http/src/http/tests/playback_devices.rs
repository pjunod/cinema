//! Playback devices (Curator ADR 0031 §5, §7): a signed-in device's
//! capabilities are kept from its successful decision request, as a record
//! of its login token that goes with the token; listed for the account and
//! for a `playback:read` key. The title page no longer lists how a version
//! plays on every device: the asking device's own answer is the decision's
//! Picture row.
use super::*;

async fn login_as(app: &Router, username: &str, password: &str, device: &str) -> String {
    let (status, body) = call(
        app,
        post(
            "/api/v1/auth/login",
            None,
            json!({"username": username, "password": password, "device": device}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["token"].as_str().expect("token").to_owned()
}

async fn login(app: &Router, device: &str) -> String {
    login_as(app, "paul", "supersecret", device).await
}

fn fel_player_caps() -> Value {
    json!({"caps": {"v": 2,
        "client": {"kind": "linux-player", "build": "test", "ua": "test", "soc": "Vendor X1"},
        "video": [{"codec": "hevc", "profiles": ["main10"], "dv_profiles": [5, 7, 8],
                   "present": ["pq", "hlg"]}, {"codec": "h264"}],
        "audio": ["aac", "truehd"], "containers": ["mkv", "mp4"],
        "display": {"hdr": true, "dolby_vision": true}}})
}

async fn decide(app: &Router, token: &str, file: i64, caps: Value) -> Value {
    let (status, body) = call(
        app,
        post(&format!("/api/v1/files/{file}/decision"), Some(token), caps),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn listed(app: &Router, token: &str) -> Value {
    let (status, body) = call(app, get("/api/v1/playback/devices", Some(token))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["devices"].clone()
}

#[tokio::test]
async fn a_devices_reported_capabilities_are_listed_for_its_account() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let _admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let living_room = login(&app, "Living room").await;

    assert_eq!(
        listed(&app, &living_room).await,
        json!([]),
        "nothing is known before a device reports"
    );

    decide(&app, &living_room, seed.file, fel_player_caps()).await;
    let first = listed(&app, &living_room).await[0]["recorded_at"].clone();
    // The same abilities again, from another build and user agent, write
    // nothing new: the record keeps what changes a verdict and the chip's
    // name, and both are the same here.
    let mut again = fel_player_caps();
    again["caps"]["client"] =
        json!({"kind": "linux-player", "build": "next", "ua": "other", "soc": "Vendor X1"});
    decide(&app, &living_room, seed.file, again).await;
    assert_eq!(fixture.fixture_device_caps_rows().await.expect("rows"), 1);

    let devices = listed(&app, &living_room).await;
    let devices = devices.as_array().expect("devices");
    assert_eq!(devices.len(), 1, "{devices:?}");
    let d = &devices[0];
    assert_eq!(d["device"], "Living room");
    assert_eq!(d["client"], "linux-player");
    assert_eq!(d["soc"], "Vendor X1", "the chip the device named is listed");
    assert_eq!(d["user"], "paul");
    assert_eq!(
        d["recorded_at"], first,
        "an unchanged document is not rewritten"
    );
    assert_eq!(d["hdr"]["dolby_vision"], true);
    assert_eq!(d["hdr"]["fel"], true);
    assert_eq!(d["hdr"]["profile5"], true);
    assert_eq!(d["hdr"]["dv_profiles"], json!([5, 7, 8]));
    assert_eq!(d["hdr"]["hlg"], true);
    assert_eq!(d["hdr"]["hdr10plus"], Value::Null);

    // A device that names no chip lists none.
    let bedroom = login(&app, "Bedroom").await;
    let mut unnamed = fel_player_caps();
    unnamed["caps"]["client"] = json!({"kind": "linux-player", "build": "test", "ua": "test"});
    decide(&app, &bedroom, seed.file, unnamed).await;
    let both = listed(&app, &bedroom).await;
    let unnamed = both
        .as_array()
        .expect("devices")
        .iter()
        .find(|d| d["device"] == "Bedroom")
        .expect("the second device is listed");
    assert_eq!(unnamed["soc"], Value::Null, "{unnamed}");

    // The title page names no device: how this version plays here is the
    // decision's Picture row, never a list of every signed-in device.
    let item_id = state
        .store
        .get_file(seed.file)
        .await
        .expect("file")
        .expect("file")
        .item_id;
    let (status, item) = call(
        &app,
        get(&format!("/api/v1/items/{item_id}"), Some(&living_room)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{item}");
    assert!(item["files"][0].get("plays_on").is_none(), "{item}");
}

#[tokio::test]
async fn curator_reads_every_device_with_a_playback_key_and_nothing_with_another() {
    let (app, state, _fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let phone = login(&app, "Phone").await;
    decide(&app, &phone, seed.file, fel_player_caps()).await;

    let key = |scopes: Value| {
        let app = app.clone();
        let admin = admin.clone();
        async move {
            let (status, created) = call(
                &app,
                post(
                    "/api/v1/keys",
                    Some(&admin),
                    json!({"name": "curator", "scopes": scopes}),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{created}");
            created["key_secret"].as_str().expect("secret").to_owned()
        }
    };
    let reader = key(json!(["playback:read"])).await;
    let (status, body) = call(&app, get("/api/v1/playback/devices", Some(&reader))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["devices"][0]["device"], "Phone", "{body}");
    // The key in the header every *arr application uses answers the same.
    let mut request = get("/api/v1/playback/devices", None);
    request
        .headers_mut()
        .insert("x-api-key", reader.parse().expect("header"));
    let (status, body) = call(&app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["devices"][0]["device"], "Phone", "{body}");

    let scanner = key(json!(["scan:trigger"])).await;
    let (status, _) = call(&app, get("/api/v1/playback/devices", Some(&scanner))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, get("/api/v1/playback/devices", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// The record is the sign-in's: logout, revoking the device from another,
/// a password reset and deleting the account each leave no row in the
/// store — not merely an unlisted one — with no step of their own.
#[tokio::test]
async fn every_way_a_sign_in_ends_takes_its_device_record_with_it() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let rows = || async { fixture.fixture_device_caps_rows().await.expect("rows") };

    // Logout.
    let old = login(&app, "Old TV").await;
    decide(&app, &old, seed.file, fel_player_caps()).await;
    assert_eq!(rows().await, 1);
    let (status, _) = call(&app, post("/api/v1/auth/logout", Some(&old), json!({}))).await;
    assert!(status.is_success(), "logout: {status}");
    assert_eq!(rows().await, 0, "logout");

    // Revoking a device from another of the account's devices.
    let tv = login(&app, "Living room").await;
    decide(&app, &tv, seed.file, fel_player_caps()).await;
    let devices = listed(&app, &admin).await;
    let prefix = devices[0]["id"].as_str().expect("prefix").to_owned();
    let (status, body) = call(
        &app,
        delete(&format!("/api/v1/me/devices/{prefix}"), Some(&admin)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(rows().await, 0, "device revoke");

    // A password reset signs every device of the account out.
    let (status, created) = call(
        &app,
        post(
            "/api/v1/users",
            Some(&admin),
            json!({"username": "kim", "password": "kimsecret1"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let kim = created["id"].as_i64().expect("user id");
    for device in ["Kim's phone", "Kim's tablet"] {
        let token = login_as(&app, "kim", "kimsecret1", device).await;
        decide(&app, &token, seed.file, fel_player_caps()).await;
    }
    assert_eq!(rows().await, 2);
    let (status, body) = call(
        &app,
        put(
            &format!("/api/v1/users/{kim}"),
            Some(&admin),
            json!({"password": "kimsecret2"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(rows().await, 0, "password reset");

    // Deleting the account.
    let token = login_as(&app, "kim", "kimsecret2", "Kim's laptop").await;
    decide(&app, &token, seed.file, fel_player_caps()).await;
    assert_eq!(rows().await, 1);
    let (status, body) = call(&app, delete(&format!("/api/v1/users/{kim}"), Some(&admin))).await;
    assert!(status.is_success(), "delete user: {status} {body}");
    assert_eq!(rows().await, 0, "user deletion");
}

/// An expired sign-in is listed no more than it authenticates.
#[tokio::test]
async fn an_idle_expired_sign_in_is_not_listed() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let tv = login(&app, "Living room").await;
    decide(&app, &tv, seed.file, fel_player_caps()).await;
    let now = users::unix_now();
    users::start_token_expiry_clock(state.store.as_ref(), now - 200 * 86_400)
        .await
        .expect("start the clock");
    assert!(fixture
        .fixture_set_token_last_seen(&plurx_core::auth::hash_token(&tv), now - 91 * 86_400)
        .await
        .expect("age the living-room box"));
    assert_eq!(listed(&app, &admin).await, json!([]));
}

/// A document the decision refused, or one sent for a file that does not
/// exist, is not kept: only a decision that succeeded records its caps.
#[tokio::test]
async fn a_capability_document_the_decision_refused_is_not_recorded() {
    let (app, state, fixture) = test_app_with_fixture_store();
    let _admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let tv = login(&app, "Living room").await;

    let mut refused = fel_player_caps();
    refused["caps"]["decoder_compaction"] = json!("not-a-contract");
    let (status, body) = call(
        &app,
        post(
            &format!("/api/v1/files/{}/decision", seed.file),
            Some(&tv),
            refused,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = call(
        &app,
        post(
            "/api/v1/files/999999/decision",
            Some(&tv),
            fel_player_caps(),
        ),
    )
    .await;
    assert!(status.is_client_error(), "{status} {body}");

    assert_eq!(fixture.fixture_device_caps_rows().await.expect("rows"), 0);
    assert_eq!(listed(&app, &tv).await, json!([]));
}

/// The title page's line is Play's verdict, not a second opinion: a 4K
/// Profile 7 version on a device whose decoder stops at 1080p transcodes on
/// Play, and the title page says so.
#[tokio::test]
async fn the_picture_row_reads_the_verdict_play_reaches_for_a_4k_profile_7_on_a_1080p_device() {
    use plurx_core::domain::{AudioStream, DolbyVisionFacts, ItemKind, NewItem, ProbeResult};

    let (app, state, _fixture) = test_app_with_fixture_store();
    let _admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let movie = state
        .store
        .insert_item(&NewItem {
            library_id: seed.lib,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Dune".into(),
            year: Some(2021),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let dir = crate::test_temp_path(format!("plurx-media-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("media dir");
    let path = dir.join("Dune.mkv");
    std::fs::write(&path, b"\x1a\x45\xdf\xa3 profile 7 placeholder").expect("write");
    let metadata = std::fs::metadata(&path).expect("metadata");
    let file = state
        .store
        .upsert_file(
            movie,
            &path.to_string_lossy(),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("epoch")
                .as_secs() as i64,
            &ProbeResult {
                duration_ms: Some(9_000_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                video_profile: Some("Main 10".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".into()),
                hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    el_present: Some(true),
                    rpu_present: Some(true),
                    in_band_only: false,
                },
                bitrate: Some(60_000_000),
                audio_streams: vec![AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("Profile 7 source");

    let hd_tv = json!({"caps": {"v": 2,
        "client": {"kind": "android", "build": "109"},
        "video": [{"codec": "hevc", "profiles": ["main10"], "max_height": 1080,
                   "present": ["sdr", "pq"], "dv_profiles": [5, 8]},
                  {"codec": "h264", "max_height": 1080}],
        "audio": ["aac"], "containers": ["mp4", "mkv"], "transports": ["hls"],
        "display": {"hdr": true, "dolby_vision": true}}});
    let tv = login(&app, "1080p TV").await;
    let play = decide(&app, &tv, file, hd_tv.clone()).await;
    assert_eq!(play["method"], "transcode", "{play}");

    let (status, item) = call(&app, get(&format!("/api/v1/items/{movie}"), Some(&tv))).await;
    assert_eq!(status, StatusCode::OK, "{item}");
    // The facts line every client shows as sent, worded once here: the
    // complete-title scan has not run, so the layer has no type yet.
    assert_eq!(
        item["files"][0]["dv_facts"],
        "Profile 7 · enhancement layer, type not yet scanned · level 6 · HDR10 base",
        "{item}"
    );
    assert!(item["files"][0].get("plays_on").is_none(), "{item}");
    // The asking device's Picture row names what that verdict delivers.
    let now = match play["delivered_dynamic_range"].as_str() {
        Some("hdr10") => "HDR10",
        Some("sdr") => "SDR, tone-mapped",
        other => panic!("a 1080p re-encode delivers HDR10 or SDR, not {other:?}: {play}"),
    };
    // Play's own decision carries no Picture row; the item window asks
    // `/picture` with the same capabilities.
    assert!(play.get("picture").is_none(), "{play}");
    let (status, row) = call(
        &app,
        post(&format!("/api/v1/files/{file}/picture"), Some(&tv), hd_tv),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    assert_eq!(row["picture"]["now"], now, "{row}");
    assert_ne!(row["picture"]["state"], "enhanced", "{row}");
}

/// The Picture row promises Full FEL only when this device's Play on this node
/// would attempt it: from the stored probe document, through the route.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_picture_row_promises_full_fel_only_when_play_would_attempt_it() {
    use plurx_core::domain::{AudioStream, DolbyVisionFacts, ItemKind, NewItem, ProbeResult};
    use plurx_core::store::keys;
    use plurx_core::transcode::dv_fel_qualification as q;
    use plurx_core::transcode::{EncoderCaps, Pipeline, VaapiHdrPolicy};

    let (app, mut state, _fixture) = test_app_with_fixture_store();
    let work = crate::test_tempdir().expect("work");
    let _admin = setup_admin(&app).await;
    let seed = seed_content(&state).await;
    let store = Arc::clone(&state.store);
    store
        .put_setting(keys::DV_FEL_REENCODE, "1")
        .await
        .expect("FEL re-encode on");
    let node = |name: &str, caps: EncoderCaps| {
        Arc::new(
            crate::transcode::TranscodeManager::new(
                Arc::clone(&store),
                work.path().join(name),
                caps,
                Pipeline::Cpu,
            )
            .with_hdr10_passthrough_vaapi(true),
        )
    };
    state.replace_transcode_for_test(node(
        "fel-hardware",
        EncoderCaps {
            vaapi: true,
            vaapi_hdr_policy: Some(VaapiHdrPolicy::MesaRadeonsiVbaq),
            vaapi_driver: Some("Mesa Gallium driver for AMD fixture (radeonsi)".into()),
            ..Default::default()
        },
    ));
    let hardware = router(state.clone());
    let movie = store
        .insert_item(&NewItem {
            library_id: seed.lib,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Dune".into(),
            year: Some(2021),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let path = work.path().join("Dune FEL.mkv");
    std::fs::write(&path, b"\x1a\x45\xdf\xa3 profile 7 placeholder").expect("write");
    let metadata = std::fs::metadata(&path).expect("metadata");
    let (size, mtime) = (
        metadata.len() as i64,
        metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs() as i64,
    );
    let probe = json!({"format": {"duration": "9000.0"}, "streams": [
        {"index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
         "level": 153, "width": 3840, "height": 2160, "pix_fmt": "yuv420p10le",
         "field_order": "progressive", "sample_aspect_ratio": "1:1",
         "avg_frame_rate": "24000/1001", "r_frame_rate": "24000/1001",
         "time_base": "1/1000", "start_pts": 0, "color_transfer": "smpte2084",
         "color_primaries": "bt2020", "color_space": "bt2020nc", "color_range": "tv"},
        {"index": 1, "codec_type": "audio", "codec_name": "aac", "sample_rate": "48000",
         "channels": 2, "channel_layout": "stereo"}]});
    let store_probe = |document: Value| {
        let store = Arc::clone(&store);
        let path = path.to_string_lossy().into_owned();
        async move {
            store
                .upsert_file(
                    movie,
                    &path,
                    size,
                    mtime,
                    &ProbeResult {
                        duration_ms: Some(9_000_000),
                        container: Some("mkv".into()),
                        video_codec: Some("hevc".into()),
                        video_profile: Some("Main 10".into()),
                        width: Some(3840),
                        height: Some(2160),
                        bit_depth: Some(10),
                        hdr: Some("dolby_vision".into()),
                        hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
                        dolby_vision: DolbyVisionFacts {
                            profile: Some(7),
                            level: Some(6),
                            bl_compat_id: Some(1),
                            el_present: Some(true),
                            rpu_present: Some(true),
                            in_band_only: false,
                        },
                        bitrate: Some(60_000_000),
                        audio_streams: vec![AudioStream {
                            index: 1,
                            codec: "aac".into(),
                            channels: Some(2),
                            sample_rate: Some(48_000),
                            language: Some("eng".into()),
                            default: true,
                            ..Default::default()
                        }],
                        raw_json: Some(document.to_string()),
                        ..Default::default()
                    },
                )
                .await
                .expect("Profile 7 source")
        }
    };
    let file = store_probe(probe.clone()).await;
    let device = |present: Value| {
        json!({"caps": {"v": 2,
            "client": {"kind": "android", "build": "109"},
            "video": [{"codec": "hevc", "profiles": ["main10"], "max_height": 2160,
                       "present": present, "dv_profiles": [5, 8]}],
            "audio": ["aac"],
            "audio_sinks": [{"codec": "aac", "max_channels": 2, "sample_rates_hz": [48000]}],
            "containers": ["mp4"], "transports": ["hls"],
            "hls_hevc_sample_entries": ["hvc1"],
            "display": {"hdr": true, "dolby_vision": true}}})
    };
    let tv = login(&app, "4K TV").await;
    let row = |app: &Router, body: Value| {
        let (app, tv) = (app.clone(), tv.clone());
        async move {
            let (status, answer) = call(
                &app,
                post(&format!("/api/v1/files/{file}/picture"), Some(&tv), body),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(answer["picture"]["now"], "Dolby Vision 8.1", "{answer}");
            answer["picture"].clone()
        }
    };
    #[track_caller]
    fn stays(row: &Value, why: &str) {
        assert_eq!(row["state"], "none", "{row}");
        assert_eq!(
            row["next"],
            format!("Stays on the Dolby Vision 8.1 conversion: {why}"),
            "{row}"
        );
        assert!(row.get("action").is_none(), "{row}");
    }
    let hdr = json!(["sdr", "pq"]);

    // Unscanned and unmeasured: the promise stands.
    let open = row(&hardware, device(hdr.clone())).await;
    assert_eq!(open["state"], "can_prepare", "{open}");

    // The same title on a display that lists Dolby Vision without HDR10.
    stays(
        &row(&hardware, device(json!(["sdr"]))).await,
        "this device does not report support for the rebuilt picture",
    );

    // A stored verdict for the recipe one device's play asks for. Its decoder
    // rate limit is under the native recipe's peak, and a measured refusal
    // says nothing about a higher rate, so it does not cover the native one.
    let mut capped = device(hdr.clone());
    capped["caps"]["video"][0]["max_bitrate_bps"] = json!(75_000_000);
    let planning = store
        .playback_planning_snapshot(file, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning")
        .expect("planned file");
    let caps: plurx_core::playback::DeviceCaps =
        serde_json::from_value(capped["caps"].clone()).expect("caps");
    let request = state
        .transcode
        .device_fel_request(&planning, Some(&caps), (false, true, true))
        .await
        .expect("this device's recipe");
    let mut verdict = q::FelVerdict::unmeasurable(request.identity.clone(), size, mtime, 1);
    verdict.windows = vec![
        q::WindowScore {
            start_ms: 0,
            served_mean: 3.0,
            served_p99: 4.0,
            dropped_mean: 1.0,
            dropped_p99: 2.0,
            samples: 2,
        };
        q::MIN_WINDOWS
    ];
    let mut measured = probe.clone();
    measured[q::VARIANTS_KEY] = json!({request.identity.clone(): q::FelRecipeVerdict {
        verdict,
        request,
        encoder: None,
    }});
    assert_eq!(store_probe(measured).await, file);
    stays(
        &row(&hardware, capped).await,
        "the enhancement layer adds less than re-encoding loses",
    );
    let uncapped = row(&hardware, device(hdr.clone())).await;
    assert_eq!(uncapped["state"], "can_prepare", "{uncapped}");

    // The complete-title scan found no full layer. Storing a probe drops the
    // title's scan, so the record is written onto the stored document the way
    // the scan's publication writes it.
    assert_eq!(store_probe(probe.clone()).await, file);
    let database = state.artwork_dir.with_file_name("plurx.db");
    for el_kind in [
        json!({"state": "consistent", "value": "mel"}),
        json!({"state": "inconsistent"}),
    ] {
        let scan = json!({"schema": 1, "complete": true, "decoded_frames": 10,
            "valid_l1_frames": 10, "missing_l1_frames": 0, "invalid_l1_frames": 0,
            "max_l1_pq": 2081, "mastering_luminance": {"state": "unknown"},
            "mastering_primaries": {"state": "unknown"}, "el_kind": el_kind});
        let written = rusqlite::Connection::open(&database)
            .expect("writer")
            .execute(
                "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_title_v1',json(?1))
                 WHERE id=?2",
                rusqlite::params![scan.to_string(), file],
            )
            .expect("title scan");
        assert_eq!(written, 1);
        stays(
            &row(&hardware, device(hdr.clone())).await,
            "the title scan found no full enhancement layer",
        );
    }

    // A node that cannot rebuild it, on the title that was promised above.
    assert_eq!(store_probe(probe.clone()).await, file);
    state.replace_transcode_for_test(node("fel-software", EncoderCaps::default()));
    let software = router(state.clone());
    stays(
        &row(&software, device(hdr.clone())).await,
        "this server cannot rebuild the enhancement layer with its current encoder",
    );
    // A peer that advertises the work owns such a play only while the media
    // pool may place it there.
    let mut peer =
        crate::media_pool::local_snapshot(&crate::media_pool::MediaPoolDeps::from(&state)).await;
    peer.node_id = "gpu-peer".into();
    peer.encoders = vec![serde_json::from_value(
        json!({"family": "vaapi", "max_target_height": 2160, "decoders": ["hevc"]}),
    )
    .expect("encoder offer")];
    peer.adaptive_fel_stage = true;
    peer.adaptive_worker_quote = Some(crate::media_pool::AdaptiveWorkerQuote {
        version: 1,
        owner_id: uuid::Uuid::new_v4(),
        serving_generation: 1,
    });
    state.media_pool.cache_snapshot_for_test(peer).await;
    stays(
        &row(&software, device(hdr.clone())).await,
        "this server cannot rebuild the enhancement layer with its current encoder",
    );
    store
        .put_setting(keys::CLUSTER_MEDIA_POOL_ENABLED, "1")
        .await
        .expect("media pool on");
    let placed = row(&software, device(hdr)).await;
    assert_eq!(placed["state"], "can_prepare", "{placed}");
    let stored = store
        .get_file_probe_json(file)
        .await
        .expect("probe read")
        .expect("probe document");
    assert!(
        !stored.contains(q::REQUESTS_KEY),
        "the row asked for a measurement: {stored}"
    );
}

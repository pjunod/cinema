//! Plex playback calls against a loopback fake serving scrubbed T0 captures
//! (`tests/fixtures/pms-playback`).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use plurx_plex::net::ConnectionClass;
use plurx_plex::playback::{
    DecisionOutcome, Delivery, DirectPlayProfile, PlaybackParams, SessionWire, StopOutcome,
    SubtitleChoice, TimelineState,
};
use plurx_plex::{ClientInfo, PlexToken, PmsClient, PmsError, ServerTarget};

const FIXTURE_SESSION: &str = "00000000-0000-4000-8000-000000000002";
/// The scrubbed session the owner's status fixture lists.
const STATUS_SESSION: &str = "00000000-0000-4000-8000-000000000009";
const SESSION: &str = "5b0e6a0e-1c2d-4e5f-8a9b-0c1d2e3f4a5b";
const PUBLIC: &str = "203.0.113.9";

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/pms-playback/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[derive(Clone, Default)]
struct Fake {
    seen: Arc<Mutex<Vec<(String, HeaderMap)>>>,
    stopped: Arc<Mutex<bool>>,
}

impl Fake {
    fn record(&self, uri: &Uri, h: &HeaderMap) {
        self.seen
            .lock()
            .expect("lock")
            .push((uri.to_string(), h.clone()));
    }
}

fn json(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

fn remote(h: &HeaderMap) -> bool {
    h.get("x-forwarded-for").is_some_and(|v| v == PUBLIC)
}

async fn decision(
    State(f): State<Fake>,
    Query(q): Query<HashMap<String, String>>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    if remote(&h) {
        return json(fixture("decision-remote-refused.json"));
    }
    let path = q.get("path").map(String::as_str);
    let subtitles = q.get("subtitles").map(String::as_str);
    json(fixture(
        if q.get("directPlay").map(String::as_str) == Some("1") {
            "decision-direct-play.json"
        } else if path == Some("/library/metadata/4") {
            // Plex's own default: the account's subtitle as a separate stream.
            "decision-transcode.json"
        } else if subtitles == Some("burn") {
            "decision-burn.json"
        } else {
            "decision-no-subtitles.json"
        },
    ))
}

async fn start(
    State(f): State<Fake>,
    Query(q): Query<HashMap<String, String>>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    // Item 3 answers with a master naming someone else's session.
    if q.get("path").map(String::as_str) == Some("/library/metadata/3") {
        return fixture("master.m3u8").into_response();
    }
    let session = q.get("session").cloned().unwrap_or_default();
    fixture("master.m3u8")
        .replace(FIXTURE_SESSION, &session)
        .into_response()
}

async fn index(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    fixture("index.m3u8").into_response()
}

async fn segment(
    State(f): State<Fake>,
    Path(_): Path<(String, String)>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    f.record(&uri, &h);
    ([("content-type", "video/mp2t")], vec![0x47u8; 188 * 4]).into_response()
}

async fn stop(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    let mut stopped = f.stopped.lock().expect("lock");
    if *stopped {
        return StatusCode::NOT_FOUND.into_response();
    }
    *stopped = true;
    StatusCode::OK.into_response()
}

async fn timeline(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("timeline-playing.json"))
}

async fn status(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("status-sessions-owner.json").replace(STATUS_SESSION, SESSION))
}

async fn sessions(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    json(fixture("transcode-sessions.json"))
}

async fn part(State(f): State<Fake>, uri: Uri, h: HeaderMap) -> Response {
    f.record(&uri, &h);
    if remote(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let body: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
    match h.get("range").and_then(|v| v.to_str().ok()) {
        Some("bytes=0-1023") => (
            StatusCode::PARTIAL_CONTENT,
            [
                ("content-range", "bytes 0-1023/4096"),
                ("content-type", "video/x-matroska"),
            ],
            body[..1024].to_vec(),
        )
            .into_response(),
        Some(_) => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [("content-range", "bytes */4096")],
        )
            .into_response(),
        None => ([("content-type", "video/x-matroska")], body).into_response(),
    }
}

async fn serve() -> (String, Fake) {
    let fake = Fake::default();
    let app = Router::new()
        .without_v07_checks()
        .route("/video/:/transcode/universal/decision", get(decision))
        .route("/video/:/transcode/universal/start.m3u8", get(start))
        .route(
            "/video/:/transcode/universal/session/{session}/base/index.m3u8",
            get(index),
        )
        .route(
            "/video/:/transcode/universal/session/{session}/base/{name}",
            get(segment),
        )
        .route("/video/:/transcode/universal/stop", get(stop))
        .route("/:/timeline", get(timeline))
        .route("/transcode/sessions", get(sessions))
        .route("/status/sessions", get(status))
        .route("/library/parts/{id}/{stamp}/{file}", get(part))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), fake)
}

fn client(base: &str) -> PmsClient {
    PmsClient::new(
        &ClientInfo {
            client_identifier: "fixture-client".into(),
            product: "Cinema".into(),
            version: "0.0.0".into(),
            platform: "Linux".into(),
            device_name: "Cinema".into(),
        },
        &ServerTarget {
            base_url: base.to_owned(),
            resolve: None,
            class: ConnectionClass::Local,
        },
        std::time::Duration::from_secs(5),
    )
    .expect("client")
}

fn token() -> PlexToken {
    PlexToken::new("server-token").expect("token")
}

fn params() -> PlaybackParams {
    PlaybackParams {
        rating_key: "2".into(),
        media_index: 0,
        part_index: 0,
        direct_play: None,
        direct_stream: false,
        max_width: 1280,
        max_height: 720,
        max_video_bitrate_kbps: 3000,
        audio_stream_id: None,
        subtitles: SubtitleChoice::None,
    }
}

fn viewer() -> IpAddr {
    "198.51.100.7".parse().expect("addr")
}

#[tokio::test]
async fn a_transcode_session_runs_from_decision_to_stop() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, Some(viewer())).expect("wire");

    let DecisionOutcome::Accepted(decision) = pms
        .decision(&token(), &wire, &params())
        .await
        .expect("decision")
    else {
        panic!("transcode accepted");
    };
    assert_eq!(decision.general_code, 1001);
    let subtitle = decision
        .streams
        .iter()
        .find(|s| s.stream_type == 3)
        .expect("subtitle listed");
    assert_eq!(subtitle.decision.as_deref(), Some("ignore"));
    assert_eq!(decision.delivery, Delivery::Transcode);
    assert_eq!(decision.duration_ms, Some(360021));
    assert_eq!(decision.video_codec.as_deref(), Some("h264"));
    assert!(decision.streams.iter().any(|s| s.stream_type == 2));

    let master = pms
        .start_master(&token(), &wire, &params())
        .await
        .expect("master");
    assert!(master.contains(&format!("session/{SESSION}/base/index.m3u8")));
    let index = pms.session_index(&token(), &wire).await.expect("index");
    assert!(index.contains("00000.ts") && index.contains("#EXT-X-ENDLIST"));

    let mut seg = pms.segment(&token(), &wire, 3).await.expect("segment");
    assert_eq!(seg.header("content-type"), Some("video/mp2t"));
    let mut total = 0;
    while let Some(chunk) = seg.next_chunk().await.expect("chunk") {
        total += chunk.len();
    }
    assert_eq!(total, 188 * 4);

    pms.timeline(&token(), &wire, "2", TimelineState::Playing, 5000, 360021)
        .await
        .expect("timeline");
    let listed = pms.transcode_sessions(&token()).await.expect("sessions");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].max_offset_available.is_some());

    assert_eq!(
        pms.stop(&token(), &wire).await.expect("stop"),
        StopOutcome::Stopped
    );
    assert_eq!(
        pms.stop(&token(), &wire).await.expect("stop again"),
        StopOutcome::Absent
    );

    let seen = fake.seen.lock().expect("lock").clone();
    for (uri, h) in &seen {
        assert!(!uri.contains("server-token"), "token never in a URL: {uri}");
        assert_eq!(h.get("x-plex-token").expect("token header"), "server-token");
        if uri.starts_with("/transcode/sessions") {
            continue;
        }
        assert_eq!(
            h.get("x-forwarded-for").expect("viewer address"),
            "198.51.100.7",
            "every session request forwards the viewer: {uri}"
        );
        assert!(
            uri.contains(SESSION),
            "every session request names it: {uri}"
        );
    }
    let decision_uri = &seen[0].0;
    assert!(decision_uri.contains("offset=0"), "{decision_uri}");
    assert!(!decision_uri.contains("location="), "{decision_uri}");
    assert!(decision_uri.contains("directPlay=0"), "{decision_uri}");
}

#[tokio::test]
async fn a_remote_refusal_is_final_and_typed() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, Some(PUBLIC.parse().expect("addr"))).expect("wire");
    assert_eq!(
        pms.decision(&token(), &wire, &params())
            .await
            .expect("decision"),
        DecisionOutcome::RemoteNotAllowed
    );
    let err = pms
        .part(
            &token(),
            &wire,
            "/library/parts/2/1796338723/file.mkv",
            None,
            false,
        )
        .await
        .expect_err("part bytes refused");
    assert!(matches!(err, PmsError::Forbidden), "{err:?}");
}

#[tokio::test]
async fn direct_play_is_offered_with_a_profile_and_bytes_keep_range_semantics() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.direct_play = Some(DirectPlayProfile {
        container: "mkv".into(),
        video_codecs: vec!["h264".into()],
        audio_codecs: vec!["aac".into(), "eac3".into()],
    });
    let DecisionOutcome::Accepted(decision) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("direct play accepted");
    };
    assert_eq!(decision.delivery, Delivery::DirectPlay);
    let (uri, _) = fake.seen.lock().expect("lock")[0].clone();
    assert!(uri.contains("add-direct-play-profile"), "{uri}");

    let key = "/library/parts/2/1796338723/file.mkv";
    let mut ranged = pms
        .part(&token(), &wire, key, Some("bytes=0-1023"), false)
        .await
        .expect("range");
    assert_eq!(ranged.status(), 206);
    assert_eq!(ranged.header("content-range"), Some("bytes 0-1023/4096"));
    let mut n = 0;
    while let Some(c) = ranged.next_chunk().await.expect("chunk") {
        n += c.len();
    }
    assert_eq!(n, 1024);
    let outside = pms
        .part(&token(), &wire, key, Some("bytes=9000-"), false)
        .await
        .expect("416 is an answer");
    assert_eq!(outside.status(), 416);
    assert!(pms
        .part(&token(), &wire, "/library/parts/2/../../x", None, false)
        .await
        .is_err());
    let (uri, _) = fake
        .seen
        .lock()
        .expect("lock")
        .last()
        .cloned()
        .expect("seen");
    assert!(
        uri.contains(&format!("X-Plex-Session-Identifier={SESSION}")),
        "{uri}"
    );
}

#[tokio::test]
async fn a_master_naming_another_session_is_refused() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.rating_key = "3".into();
    assert!(matches!(
        pms.start_master(&token(), &wire, &p).await,
        Err(PmsError::Protocol(_))
    ));
}

#[tokio::test]
async fn subtitles_are_burned_or_refused_never_left_as_a_separate_stream() {
    let (base, fake) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let mut p = params();
    p.subtitles = SubtitleChoice::Burn(5);
    let DecisionOutcome::Accepted(decision) =
        pms.decision(&token(), &wire, &p).await.expect("decision")
    else {
        panic!("burn accepted");
    };
    assert!(decision
        .streams
        .iter()
        .any(|s| s.id == 5 && s.decision.as_deref() == Some("burn")));
    let (uri, _) = fake
        .seen
        .lock()
        .expect("lock")
        .last()
        .cloned()
        .expect("seen");
    assert!(
        uri.contains("subtitles=burn") && uri.contains("subtitleStreamID=5"),
        "{uri}"
    );

    // A subtitle stream that does not exist cannot be burned.
    p.subtitles = SubtitleChoice::Burn(99);
    assert!(matches!(
        pms.decision(&token(), &wire, &p).await,
        Err(PmsError::Protocol(_))
    ));
    // Plex sending a subtitle as its own stream is refused.
    let mut q = params();
    q.rating_key = "4".into();
    assert!(matches!(
        pms.decision(&token(), &wire, &q).await,
        Err(PmsError::Protocol(_))
    ));
}

#[tokio::test]
async fn the_owner_reads_how_plex_classified_a_session() {
    let (base, _) = serve().await;
    let pms = client(&base);
    let wire = SessionWire::new(SESSION, None).expect("wire");
    let found = pms
        .session_location(&token(), &wire)
        .await
        .expect("status")
        .expect("listed");
    assert_eq!(found.location.as_deref(), Some("wan"));
    assert_eq!(found.local, Some(false));
    let other = SessionWire::new("11111111-2222-4333-8444-555555555555", None).expect("wire");
    assert!(pms
        .session_location(&token(), &other)
        .await
        .expect("status")
        .is_none());
}

/// A token Plex no longer accepts (401) and a request Plex refuses to a
/// token it accepts (403) stay apart on every call: bodies (stop, timeline,
/// the owner's status) and streams (segments) alike. Only the first is a
/// rejected sign-in.
#[tokio::test]
async fn a_rejected_token_and_a_refused_request_stay_distinct() {
    async fn refuse(h: HeaderMap) -> Response {
        match h.get("x-plex-token").and_then(|v| v.to_str().ok()) {
            Some("revoked") => StatusCode::UNAUTHORIZED.into_response(),
            _ => StatusCode::FORBIDDEN.into_response(),
        }
    }
    let app = Router::new()
        .without_v07_checks()
        .route(
            "/video/:/transcode/universal/session/{session}/base/{name}",
            get(refuse),
        )
        .route("/video/:/transcode/universal/stop", get(refuse))
        .route("/:/timeline", get(refuse))
        .route("/status/sessions", get(refuse));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let pms = client(&format!("http://{addr}"));
    let wire = SessionWire::new(SESSION, None).expect("wire");
    for (token, unauthorized) in [("revoked", true), ("shared", false)] {
        let token = PlexToken::new(token).expect("token");
        let expected = |error: &PmsError| {
            if unauthorized {
                matches!(error, PmsError::Unauthorized)
            } else {
                matches!(error, PmsError::Forbidden)
            }
        };
        let Err(segment) = pms.segment(&token, &wire, 0).await else {
            panic!("segment refused");
        };
        assert!(expected(&segment), "{segment:?}");
        let stop = pms.stop(&token, &wire).await.expect_err("stop refused");
        assert!(expected(&stop), "{stop:?}");
        let timeline = pms
            .timeline(&token, &wire, "2", TimelineState::Playing, 0, 1000)
            .await
            .expect_err("timeline refused");
        assert!(expected(&timeline), "{timeline:?}");
        let status = pms
            .session_location(&token, &wire)
            .await
            .expect_err("status refused");
        assert!(expected(&status), "{status:?}");
    }
}

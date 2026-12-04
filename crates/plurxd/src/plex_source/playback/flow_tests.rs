//! Plex playback end to end, through the public router, against a loopback
//! fake Plex Media Server serving the scrubbed T0 captures
//! (`crates/plurx-plex/tests/fixtures/pms` and `pms-playback`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use plurx_core::sharing::{Assignment, MutationOutcome, SourceId};
use plurx_core::sharing_catalogue::SharedReference;
use plurx_core::sharing_file_locators::FileLocatorReference;
use plurx_core::store::keys::PLEX_SOURCE_ENABLED;
use plurx_plex::net::ConnectionClass;
use plurx_plex::ServerTarget;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::super::test_support::{receiver, Receiver};
use super::*;
use crate::http::error::ApiErrorCode;
use crate::sharing::{CatalogueRead, CatalogueReply};

/// The session the scrubbed master names; the fake answers with the
/// session it was asked for, as Plex does.
const FIXTURE_SESSION: &str = "00000000-0000-4000-8000-000000000002";
/// A globally routable viewer, forwarded to Plex.
const VIEWER: &str = "8.8.4.4";
/// A viewer the fake server refuses as remote (Plex code 2013).
const REMOTE: &str = "1.1.1.1";
const STOP: &str = "/video/:/transcode/universal/stop";

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/../plurx-plex/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// What the fake Plex server was asked, path and query.
#[derive(Clone, Default)]
struct Pms {
    seen: Arc<Mutex<Vec<String>>>,
}

impl Pms {
    fn asked(&self, prefix: &str) -> Vec<String> {
        self.seen
            .lock()
            .expect("seen")
            .iter()
            .filter(|uri| uri.starts_with(prefix))
            .cloned()
            .collect()
    }
}

fn answer(pms: &Pms, uri: &Uri, h: &HeaderMap, body: impl FnOnce() -> Response) -> Response {
    pms.seen.lock().expect("seen").push(uri.to_string());
    if h.get("x-plex-token").is_none_or(|v| v != "server-token") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    body()
}

fn json_body(name: &str) -> Response {
    ([("content-type", "application/json")], fixture(name)).into_response()
}

async fn serve() -> (String, Pms) {
    let pms = Pms::default();
    let app = axum::Router::new()
        .without_v07_checks()
        .route(
            "/library/sections",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || json_body("pms/sections-A.json"))
            }),
        )
        .route(
            "/library/metadata/1",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || json_body("pms/metadata-movie-1.json"))
            }),
        )
        .route(
            "/video/:/transcode/universal/decision",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                let remote = h.get("x-forwarded-for").is_some_and(|v| v == REMOTE);
                answer(&p, &uri, &h, || {
                    json_body(if remote {
                        "pms-playback/decision-remote-refused.json"
                    } else {
                        "pms-playback/decision-no-subtitles.json"
                    })
                })
            }),
        )
        .route(
            "/video/:/transcode/universal/start.m3u8",
            get(
                |State(p): State<Pms>,
                 Query(q): Query<HashMap<String, String>>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let session = q.get("session").cloned().unwrap_or_default();
                    answer(&p, &uri, &h, || {
                        fixture("pms-playback/master.m3u8")
                            .replace(FIXTURE_SESSION, &session)
                            .into_response()
                    })
                },
            ),
        )
        .route(
            "/video/:/transcode/universal/session/{session}/base/index.m3u8",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || {
                    fixture("pms-playback/index.m3u8").into_response()
                })
            }),
        )
        .route(
            "/video/:/transcode/universal/session/{session}/base/{name}",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || {
                    ([("content-type", "video/mp2t")], vec![0x47_u8; 188 * 4]).into_response()
                })
            }),
        )
        .route(
            STOP,
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || StatusCode::OK.into_response())
            }),
        )
        .route(
            "/:/timeline",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || {
                    json_body("pms-playback/timeline-playing.json")
                })
            }),
        )
        .with_state(pms.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), pms)
}

/// An enabled Plex import of an owned server, one viewer assigned its
/// Movies library and linked to Plex, and a locator for movie 1's file.
struct Harness {
    receiver: Receiver,
    login: &'static str,
    import: Uuid,
    locator: String,
    pms: Pms,
}

impl Harness {
    fn state(&self) -> &AppState {
        &self.receiver.state
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        peer: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>, Option<&'static str>) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.login));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            peer.parse().expect("peer"),
            40_000,
        )));
        let response = crate::http::router(self.state().clone())
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let code = response.extensions().get::<ApiErrorCode>().map(|c| c.0);
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, headers, bytes.to_vec(), code)
    }

    fn start_uri(&self) -> String {
        format!(
            "/api/v1/shared/imports/{}/files/{}/hls/sessions",
            self.import, self.locator
        )
    }

    async fn start(&self, peer: &str, body: &Value) -> (StatusCode, Value, Option<&'static str>) {
        let (status, headers, bytes, code) = self
            .call(Method::POST, &self.start_uri(), peer, &[], Some(body))
            .await;
        if status == StatusCode::OK {
            assert_eq!(
                headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
                Some(&b"no-store"[..])
            );
        }
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            code,
        )
    }

    async fn unsettled(&self) -> usize {
        self.state()
            .store
            .unsettled_plex_sessions(256)
            .await
            .expect("unsettled")
            .len()
    }

    /// Wait for every Plex row to settle.
    async fn settled(&self) {
        for _ in 0..100 {
            if self.unsettled().await == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("Plex rows did not settle");
    }
}

async fn harness() -> Harness {
    let receiver = receiver().await;
    let state = &receiver.state;
    state
        .store
        .put_setting(PLEX_SOURCE_ENABLED, "true")
        .await
        .expect("switch");
    let viewer = state
        .store
        .create_user("plex-playback-viewer", "fixture-hash", false)
        .await
        .expect("viewer");
    let login = "plex-playback-login";
    state
        .store
        .create_token(&plurx_core::auth::hash_token(login), viewer.id, None)
        .await
        .expect("login");
    state
        .store
        .put_plex_account(&plurx_core::domain::PlexAccountLink {
            user_id: viewer.id,
            account_uuid: "acct".into(),
            username: "plex-viewer".into(),
            token: state
                .sharing
                .key
                .seal_plex(
                    plurx_core::secrets::PlexSecret::Account {
                        user_id: viewer.id,
                        account_uuid: "acct",
                    },
                    "account-token",
                )
                .expect("seal"),
            linked_at_ms: 1,
            last_checked_at_ms: 0,
            last_error: None,
        })
        .await
        .expect("link");
    let import = crate::http::plex_import_test_fixture(state, viewer.id).await;
    let stored = state
        .store
        .sharing_import(import)
        .await
        .expect("import")
        .expect("present");
    let movies = SourceId::parse("1").expect("id");
    assert!(matches!(
        state
            .store
            .assign_share_viewers(
                import,
                stored.summary.assignment_generation,
                vec![Assignment {
                    library_id: movies.clone(),
                    user_id: viewer.id,
                }],
                clock_ms(),
            )
            .await
            .expect("assign"),
        MutationOutcome::Applied
    ));
    let record = state
        .store
        .plex_import(import)
        .await
        .expect("record")
        .expect("present");
    let (base, pms) = serve().await;
    state.sharing.plex.pin_selection(
        import,
        ServerTarget {
            base_url: base,
            resolve: None,
            class: ConnectionClass::Local,
        },
        record.updated_at_ms,
    );
    let item = SourceId::parse("1").expect("id");
    let Ok((_, CatalogueReply::Item(details))) = state
        .sharing
        .read_catalogue(state, import, viewer.id, CatalogueRead::Item(item.clone()))
        .await
    else {
        panic!("item");
    };
    let file = details.files.first().expect("a playable file");
    let stored = state
        .store
        .sharing_import(import)
        .await
        .expect("import")
        .expect("present");
    let locator = receiver
        .locator_key()
        .await
        .issue(&FileLocatorReference {
            item: SharedReference {
                import_id: import,
                server_id: stored.summary.source_server_id,
                catalogue_epoch: stored.summary.catalogue_epoch,
                library_id: movies,
                item_id: item,
            },
            lifecycle_generation: stored.summary.lifecycle_generation,
            file_id: file.file_id.clone(),
            revision: file.revision.clone(),
        })
        .expect("locator")
        .as_str()
        .to_owned();
    Harness {
        receiver,
        login,
        import,
        locator,
        pms,
    }
}

fn start_request(playback_id: &str) -> Value {
    json!({
        "playback_id": playback_id,
        "request_id": Uuid::new_v4(),
        "start": 0,
        "copy": false,
        "height": 720,
        "quality_auto": false,
        "presentation": "vod",
        "transport": "native",
        "subtitle": null,
        "audio": 1,
        "audio_offset_ms": 0,
        "block_budget_secs": 12,
        "preserve_dolby_vision": false,
        "hdr10": false,
        "native_subtitles": false,
        "caps": {"v": 2, "video": [{"codec": "h264", "max_height": 2160, "present": ["sdr"]}],
                 "audio": ["aac"], "containers": ["mp4"], "transports": ["hls", "progressive"]}
    })
}

fn session_of(answer: &Value) -> Uuid {
    Uuid::parse_str(answer["session_id"].as_str().expect("session")).expect("uuid")
}

#[tokio::test]
async fn a_plex_start_is_served_by_the_plex_media_layer_and_ends_with_a_plex_stop() {
    let h = harness().await;
    let request = start_request("tv-1");
    let (status, answer, code) = h.start(VIEWER, &request).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    let session = session_of(&answer);
    let base = format!("/api/v1/hls/{session}");
    assert_eq!(answer["playlist_url"], json!(format!("{base}/master.m3u8")));
    assert_eq!(answer["vod"], json!(true));
    // The height Plex decided (the capture's 718x404), not the rung asked for.
    assert_eq!(answer["height"], json!(404));
    // Plex was told who is watching: the viewer, never this server's peer.
    let decision = h.pms.asked("/video/:/transcode/universal/decision");
    assert_eq!(decision.len(), 1);
    assert!(decision[0].contains("maxVideoBitrate=") && decision[0].contains("audioStreamID=2"));

    // An exact retry replays the published answer; nothing new is started.
    let (status, replay, _) = h.start(VIEWER, &request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay, answer);
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/start.m3u8").len(),
        1
    );

    let (status, _, master, _) = h
        .call(
            Method::GET,
            &format!("{base}/master.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let master = String::from_utf8(master).expect("text");
    assert!(
        master.starts_with("#EXTM3U") && !master.contains("session/"),
        "{master}"
    );
    let (status, _, index, _) = h
        .call(
            Method::GET,
            &format!("{base}/index.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let index = String::from_utf8(index).expect("text");
    assert!(
        index.contains("seg0.ts") && index.contains("seg45.ts") && index.contains("#EXT-X-ENDLIST")
    );
    // The index was read from Plex once, at Start.
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/session/").len(),
        1
    );

    let (status, headers, segment, _) = h
        .call(Method::GET, &format!("{base}/seg0.ts"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(segment.len(), 188 * 4);
    assert_eq!(
        headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"private, max-age=600"[..])
    );
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/session/").len(),
        2
    );
    // A segment the index does not list is never asked of Plex.
    let (status, _, _, _) = h
        .call(Method::GET, &format!("{base}/seg46.ts"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/session/").len(),
        2
    );

    let (status, _, status_body, _) = h
        .call(Method::GET, &format!("{base}/status"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let status_body: Value = serde_json::from_slice(&status_body).expect("status");
    assert_eq!(
        status_body["status"]["playlist_shape"],
        json!("vod"),
        "{status_body}"
    );
    assert_eq!(status_body["status"]["final"], json!(true));

    // DELETE answers once access has ended; Plex is stopped and told the
    // viewer stopped, and the row settles.
    let (status, _, _, _) = h.call(Method::DELETE, &base, VIEWER, &[], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    h.settled().await;
    assert_eq!(h.pms.asked(STOP).len(), 1);
    assert!(h
        .pms
        .asked("/:/timeline")
        .iter()
        .any(|t| t.contains("state=stopped")));
    assert!(h.state().sharing.plex_sessions.get(session).is_none());
    // An ended session answers as ended and never reaches Plex or Local HLS.
    let (status, _, _, _) = h
        .call(
            Method::GET,
            &format!("{base}/index.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _, _) = h.call(Method::DELETE, &base, VIEWER, &[], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn plex_start_refusals_are_typed_and_leave_plex_owing_nothing() {
    let h = harness().await;
    // Plex refuses a remote viewer: typed, and the row settles at once.
    let (status, _, code) = h.start(REMOTE, &start_request("tv-remote")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_remote_not_allowed"));
    assert_eq!(h.unsettled().await, 0);
    assert!(h
        .pms
        .asked("/video/:/transcode/universal/start.m3u8")
        .is_empty());

    // A forwarding header from a peer that is not a trusted proxy.
    let (status, _, _, code) = h
        .call(
            Method::POST,
            &h.start_uri(),
            VIEWER,
            &[("x-forwarded-for", REMOTE)],
            Some(&start_request("tv-forwarded")),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, Some("sharing_plex_viewer_address_unverified"));

    // A native subtitle cannot be reported as burned.
    let mut native = start_request("tv-native");
    native["subtitle"] = json!(0);
    native["native_subtitles"] = json!(true);
    let (status, _, code) = h.start(VIEWER, &native).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code, Some("sharing_plex_subtitle_unsupported"));

    // Only refusals reached Plex's decision; nothing was started.
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/decision").len(),
        1
    );
    assert_eq!(h.unsettled().await, 0);
}

#[tokio::test]
async fn a_plex_session_stops_serving_once_its_authority_is_gone() {
    let h = harness().await;
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-off")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let session_id = session_of(&answer);
    let base = format!("/api/v1/hls/{session_id}");
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    assert!(session.renew(h.state()).await.is_ok());

    h.state()
        .store
        .put_setting(PLEX_SOURCE_ENABLED, "false")
        .await
        .expect("switch off");
    assert!(session.renew(h.state()).await.is_err());
    let (status, _, _, _) = h
        .call(Method::GET, &format!("{base}/seg1.ts"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(h.pms.asked("/video/:/transcode/universal/session/").len() == 1);
    let (status, _, body, _) = h
        .call(
            Method::POST,
            &format!("{base}/control"),
            VIEWER,
            &[(header::CONTENT_TYPE.as_str(), "application/json")],
            Some(&json!({})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::GONE,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let (status, _, _, _) = h.call(Method::DELETE, &base, VIEWER, &[], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    h.settled().await;
    assert_eq!(h.pms.asked(STOP).len(), 1);
}

#[tokio::test]
async fn the_sweep_stops_and_settles_a_session_whose_owner_lapsed() {
    let h = harness().await;
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-orphan")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let session_id = session_of(&answer);
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    // The owner is gone: nothing here holds the session, and its lease
    // lapsed. (Its actor first renews after `RENEW_EVERY`.)
    h.state().sharing.plex_sessions.remove(session_id);
    rusqlite::Connection::open(h.receiver.path())
        .expect("writer")
        .execute(
            "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
            rusqlite::params![clock_ms() - 1, session.incarnation.to_string()],
        )
        .expect("lapse");
    let (status, _, _, _) = h
        .call(
            Method::GET,
            &format!("/api/v1/hls/{session_id}/index.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a lapsed Plex route is ended"
    );

    let mut attempts = super::super::sweep::Attempts::new();
    super::super::sweep::sweep_once(h.state(), &mut attempts).await;
    assert_eq!(h.unsettled().await, 0);
    let stops = h.pms.asked(STOP);
    assert_eq!(stops.len(), 1);
    assert!(stops[0].contains(&session.incarnation.to_string()));
}

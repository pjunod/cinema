//! Plex playback end to end, through the public router, against a loopback
//! fake Plex Media Server serving the scrubbed T0 captures
//! (`crates/plurx-plex/tests/fixtures/pms` and `pms-playback`).

use std::collections::{HashMap, HashSet};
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
const DECISION: &str = "/video/:/transcode/universal/decision";
const START: &str = "/video/:/transcode/universal/start.m3u8";
/// How long a test waits for a session's end phase before failing; it
/// only keeps a session that never ends from hanging the test.
const END_BOUND: Duration = Duration::from_secs(60);

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/../plurx-plex/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// What the fake Plex server was asked, path and query, and the viewer
/// address each request carried in `X-Forwarded-For`.
#[derive(Clone, Default)]
struct Pms {
    seen: Arc<Mutex<Vec<Asked>>>,
    /// Held by a test to keep Plex's decision answer waiting: a Start
    /// still in flight.
    decision_gate: Arc<tokio::sync::Mutex<()>>,
    /// Held by a test to keep Plex's item read waiting: a Start that has
    /// not reached Plex's decision yet.
    metadata_gate: Arc<tokio::sync::Mutex<()>>,
    /// The token each request carried, by path and query (T4b).
    tokens: Arc<Mutex<Vec<(String, String)>>>,
    /// Tokens the server answers with this status instead (401 rejected,
    /// 403 refused access).
    refused: Arc<Mutex<HashMap<String, StatusCode>>>,
    /// Tokens whose account's share hides movie 1.
    hidden: Arc<Mutex<Vec<String>>>,
    /// Section keys a viewer's own token is not shared (T4c): its section
    /// list leaves them out.
    unshared_sections: Arc<Mutex<Vec<String>>>,
    /// Requests under a path prefix with a token answered with this status
    /// instead: one call refused while the others serve.
    refused_at: Arc<Mutex<Vec<RefusedAt>>>,
    /// Every account's view state of movie 1 starts as shared viewer B's
    /// captured partial stop (T6, `t4d-04-partial-Bs`): `viewOffset`
    /// 108006 ms, `lastViewedAt`, no `viewCount`. Otherwise it starts
    /// never watched.
    viewed: Arc<std::sync::atomic::AtomicBool>,
    /// Each account's own view state, by (token, rating key), as Plex keeps
    /// it (T6 F20-F23): a timeline at 90 % or more counts one view once per
    /// Plex session, a scrobble counts one more, an unscrobble clears it.
    /// Absent: as `viewed` seeds it.
    views: Arc<Mutex<HashMap<(String, String), View>>>,
    /// The (token, rating key, Plex session) whose timeline already counted.
    counted: Arc<Mutex<HashSet<(String, String, String)>>>,
    /// Tokens whose read of movie 1 answers only after this long (T4d).
    slow_items: Arc<Mutex<Vec<(String, Duration)>>>,
    /// Movie 1's video is SDR (its HDR10 colour fields stripped), so a
    /// client's caps can cover it for direct play (T3b-3a).
    sdr: Arc<std::sync::atomic::AtomicBool>,
    /// A direct-play ask is answered with direct play of movie 1's part;
    /// otherwise Plex answers it with a transcode (1001).
    direct_play: Arc<std::sync::atomic::AtomicBool>,
    /// The part's bytes answer with this total length in `Content-Range`
    /// instead of their own: a file that changed under the decision.
    part_total: Arc<Mutex<Option<u64>>>,
    /// A direct ask is answered with this captured decision instead (T6 D3:
    /// the width refusal 3000, the bandwidth refusal 3001; F35).
    direct_decision: Arc<Mutex<Option<&'static str>>>,
    /// The part's bytes are refused as a remote viewer without a pass is,
    /// with Plex's own body (F31).
    pass_refused: Arc<std::sync::atomic::AtomicBool>,
    /// The sessions Plex decided to play directly, and of those the ones a
    /// timeline listed (F37: listed from the first timeline, gone at
    /// `stopped`), as the owner's `/status/sessions` answers them.
    direct_sessions: Arc<Mutex<HashSet<String>>>,
    listed: Arc<Mutex<HashSet<String>>>,
    /// The owner's list leaves direct sessions out (a session Plex never
    /// listed), or classifies them `lan` instead of F29's `wan`.
    unlisted: Arc<std::sync::atomic::AtomicBool>,
    listed_lan: Arc<std::sync::atomic::AtomicBool>,
}

/// The scrubbed direct session the T6 D3 listing capture names.
const DIRECT_STATUS_SESSION: &str = "00000000-0000-4000-8000-0000000000d1";

/// The owner's `/status/sessions`: the captured transcode listing, plus each
/// listed direct session as the D3 capture lists one (`Session.id` our
/// identifier, `wan`, Part decision `directplay`; F29, F37).
fn status_body(listed: &[String], lan: bool) -> Response {
    let mut body: Value =
        serde_json::from_str(&fixture("pms-playback/status-sessions-owner.json")).expect("status");
    let direct: Value =
        serde_json::from_str(&fixture("pms-playback/status-sessions-direct.json")).expect("direct");
    let template = &direct["MediaContainer"]["Metadata"][0];
    assert_eq!(template["Session"]["id"], json!(DIRECT_STATUS_SESSION));
    let metadata = body["MediaContainer"]["Metadata"]
        .as_array_mut()
        .expect("metadata");
    for session in listed {
        let mut entry = template.clone();
        entry["Session"]["id"] = json!(session);
        if lan {
            entry["Session"]["location"] = json!("lan");
        }
        metadata.push(entry);
    }
    let size = metadata.len();
    body["MediaContainer"]["size"] = json!(size);
    ([("content-type", "application/json")], body.to_string()).into_response()
}

/// One account's own view state of one item on the fake (T6 F20): what its
/// item read answers as `viewCount` (absent when 0), `viewOffset` (ms) and
/// `lastViewedAt` (s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct View {
    count: i64,
    offset: Option<i64>,
    last_viewed_at: Option<i64>,
}

/// When the fake says a view happened, in seconds (B's capture).
const VIEWED_AT: i64 = 1_796_733_415;

/// Movie 1's part as the capture lists it (T3b-3a).
pub(super) const PART_KEY: &str = "/library/parts/1/1796338873/file.mkv";
pub(super) const PART_SIZE: u64 = 140_944_212;

/// The part's byte at `offset`: a pattern a range answer is checked by.
pub(super) fn part_byte(offset: u64) -> u8 {
    (offset % 251) as u8
}

/// Plex's direct-play decision (T0 capture of movie 2) rewritten to name
/// movie 1's media and part.
fn direct_play_decision() -> Response {
    let mut body: Value =
        serde_json::from_str(&fixture("pms-playback/decision-direct-play.json")).expect("decision");
    let media = &mut body["MediaContainer"]["Metadata"][0]["Media"][0];
    media["id"] = json!("1");
    media["container"] = json!("mkv");
    media["videoCodec"] = json!("hevc");
    media["audioCodec"] = json!("eac3");
    let part = &mut media["Part"][0];
    part["id"] = json!("1");
    part["key"] = json!(PART_KEY);
    part["size"] = json!(PART_SIZE);
    part["Stream"][0]["codec"] = json!("hevc");
    part["Stream"][1]["codec"] = json!("eac3");
    body["MediaContainer"]["Metadata"][0]["ratingKey"] = json!("1");
    ([("content-type", "application/json")], body.to_string()).into_response()
}

/// A closed `Range: bytes=a-b` of the part, as Plex answers one.
fn part_range(h: &HeaderMap, total: Option<u64>) -> Response {
    let Some((start, end)) = h
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.split_once('-'))
        .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
        .filter(|(a, b)| a <= b && *b < PART_SIZE)
    else {
        return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    };
    let body: Vec<u8> = (start..=end).map(part_byte).collect();
    (
        StatusCode::PARTIAL_CONTENT,
        [
            ("content-type", "video/x-matroska".to_owned()),
            (
                "content-range",
                format!("bytes {start}-{end}/{}", total.unwrap_or(PART_SIZE)),
            ),
        ],
        body,
    )
        .into_response()
}

/// A path prefix, a token, and the status that request is answered with.
type RefusedAt = (&'static str, String, StatusCode);

/// The import's own token, the owner's on an owned server.
const SERVER_TOKEN: &str = "server-token";
/// A viewer's own token for the server, as plex.tv lists it.
const VIEWER_TOKEN: &str = "viewer-server-token";

/// One request to the fake: its path and query, and its forwarded viewer.
type Asked = (String, Option<String>);

impl Pms {
    /// The view state an account starts with: B's captured partial stop
    /// while `viewed` is set, otherwise never watched.
    fn seed(&self) -> View {
        if !self.viewed.load(std::sync::atomic::Ordering::SeqCst) {
            return View::default();
        }
        let body: Value =
            serde_json::from_str(&fixture("pms/t4d-04-partial-Bs.json")).expect("capture");
        let item = &body["MediaContainer"]["Metadata"][0];
        View {
            count: item["viewCount"].as_i64().unwrap_or(0),
            offset: item["viewOffset"].as_i64(),
            last_viewed_at: item["lastViewedAt"].as_i64(),
        }
    }

    /// `token`'s own view state of `rating_key` now.
    fn view(&self, token: &str, rating_key: &str) -> View {
        let seed = self.seed();
        self.views
            .lock()
            .expect("views")
            .get(&(token.to_owned(), rating_key.to_owned()))
            .copied()
            .unwrap_or(seed)
    }

    /// Change `token`'s own view state of `rating_key`.
    fn change_view(&self, token: &str, rating_key: &str, change: impl FnOnce(&mut View)) {
        let seed = self.seed();
        let mut views = self.views.lock().expect("views");
        change(
            views
                .entry((token.to_owned(), rating_key.to_owned()))
                .or_insert(seed),
        );
    }

    /// How often `token`'s account finished movie 1, as Plex would answer.
    fn view_count(&self, token: &str) -> i64 {
        self.view(token, "1").count
    }

    fn asked(&self, prefix: &str) -> Vec<String> {
        self.forwarded(prefix)
            .into_iter()
            .map(|(uri, _)| uri)
            .collect()
    }

    /// The tokens requests under `prefix` carried, in order.
    fn tokens(&self, prefix: &str) -> Vec<String> {
        self.tokens
            .lock()
            .expect("tokens")
            .iter()
            .filter(|(uri, _)| uri.starts_with(prefix))
            .map(|(_, token)| token.clone())
            .collect()
    }

    fn forwarded(&self, prefix: &str) -> Vec<Asked> {
        self.seen
            .lock()
            .expect("seen")
            .iter()
            .filter(|(uri, _)| uri.starts_with(prefix))
            .cloned()
            .collect()
    }
}

fn answer(pms: &Pms, uri: &Uri, h: &HeaderMap, body: impl FnOnce() -> Response) -> Response {
    let viewer = h
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    pms.seen
        .lock()
        .expect("seen")
        .push((uri.to_string(), viewer));
    let token = h
        .get("x-plex-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    pms.tokens
        .lock()
        .expect("tokens")
        .push((uri.to_string(), token.clone()));
    if let Some(status) = pms.refused.lock().expect("refused").get(&token) {
        return status.into_response();
    }
    let path = uri.to_string();
    if let Some((_, _, status)) = pms
        .refused_at
        .lock()
        .expect("refused at")
        .iter()
        .find(|(prefix, t, _)| path.starts_with(prefix) && *t == token)
    {
        return status.into_response();
    }
    if token != SERVER_TOKEN && token != VIEWER_TOKEN {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    body()
}

fn json_body(name: &str) -> Response {
    ([("content-type", "application/json")], fixture(name)).into_response()
}

/// Whether a request carried a viewer's own token (T4c): its catalogue
/// answers are the shared viewer's captures (`*-Bs`).
fn viewer_token(h: &HeaderMap) -> bool {
    h.get("x-plex-token").is_some_and(|v| v == VIEWER_TOKEN)
}

/// Plex's answer for a ratingKey the token cannot see: 404 with an HTML
/// body, never JSON (T0 capture, T4c).
fn html_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [("content-type", "text/html")],
        "<html><head><title>Not Found</title></head><body><h1>404 Not Found</h1></body></html>",
    )
        .into_response()
}

/// Movie 1's video made SDR in a catalogue answer: no HDR transfer, no
/// wide primaries, no depth above 8 bits named.
fn strip_hdr(body: &mut Value) {
    for item in body["MediaContainer"]["Metadata"]
        .as_array_mut()
        .expect("items")
    {
        if item["ratingKey"] != json!("1") {
            continue;
        }
        for stream in item["Media"][0]["Part"][0]["Stream"]
            .as_array_mut()
            .expect("streams")
        {
            if let Some(stream) = stream.as_object_mut() {
                stream.remove("colorTrc");
                stream.remove("colorPrimaries");
                stream.remove("colorSpace");
                stream.remove("bitDepth");
            }
        }
    }
}

/// A catalogue answer with movie 1's video made SDR.
fn sdr_body(name: &str) -> Response {
    let mut body: Value = serde_json::from_str(&fixture(name)).expect("metadata");
    strip_hdr(&mut body);
    ([("content-type", "application/json")], body.to_string()).into_response()
}

/// Movie 1 as the reading account sees it, with that account's own view
/// state (T4d, T6 F20): `viewCount` only when 1 or more, as Plex answers.
fn item_body(name: &str, sdr: bool, view: View) -> Response {
    let mut body: Value = serde_json::from_str(&fixture(name)).expect("metadata");
    if sdr {
        strip_hdr(&mut body);
    }
    if let Some(item) = body["MediaContainer"]["Metadata"]
        .as_array_mut()
        .and_then(|items| items.iter_mut().find(|m| m["ratingKey"] == json!("1")))
        .and_then(Value::as_object_mut)
    {
        for (field, value) in [
            ("viewCount", Some(view.count).filter(|c| *c > 0)),
            ("viewOffset", view.offset),
            ("lastViewedAt", view.last_viewed_at),
        ] {
            match value {
                Some(value) => {
                    item.insert(field.to_owned(), json!(value));
                }
                None => {
                    item.remove(field);
                }
            }
        }
    }
    ([("content-type", "application/json")], body.to_string()).into_response()
}

/// Plex's answer to a mark on a key the token cannot see (T6 F24).
fn mark_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [("content-type", "text/html")],
        fixture("pms/t4d-15-scrobble-missing-Bs.txt"),
    )
        .into_response()
}

/// The token a request carried.
fn token_of(h: &HeaderMap) -> String {
    h.get("x-plex-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

async fn serve() -> (String, Pms) {
    let pms = Pms::default();
    let app = axum::Router::new()
        .without_v07_checks()
        .route(
            "/library/sections",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                if !viewer_token(&h) {
                    return answer(&p, &uri, &h, || json_body("pms/sections-A.json"));
                }
                let unshared = p.unshared_sections.lock().expect("unshared").clone();
                answer(&p, &uri, &h, || {
                    let mut body: Value =
                        serde_json::from_str(&fixture("pms/sections-B.json")).expect("sections");
                    body["MediaContainer"]["Directory"]
                        .as_array_mut()
                        .expect("directories")
                        .retain(|d| !unshared.iter().any(|k| d["key"] == json!(k)));
                    ([("content-type", "application/json")], body.to_string()).into_response()
                })
            }),
        )
        .route(
            "/library/sections/{key}/all",
            get(
                |State(p): State<Pms>,
                 axum::extract::Path(key): axum::extract::Path<String>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let viewer = viewer_token(&h);
                    answer(&p, &uri, &h, || match key.as_str() {
                        "1" if viewer => json_body("pms/t4c-section-movie-page-Bs.json"),
                        "1" => json_body("pms/section-movie-all.json"),
                        _ => json_body("pms/section-show-all.json"),
                    })
                },
            ),
        )
        .route(
            "/library/metadata/{keys}",
            get(
                |State(p): State<Pms>,
                 axum::extract::Path(keys): axum::extract::Path<String>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let viewer = viewer_token(&h);
                    let sdr = p.sdr.load(std::sync::atomic::Ordering::SeqCst);
                    answer(&p, &uri, &h, || match keys.as_str() {
                        "1,2" if sdr => sdr_body("pms/metadata-batch.json"),
                        "1,2" if viewer => json_body("pms/t4c-metadata-batch-Bs.json"),
                        "1,2" => json_body("pms/metadata-batch.json"),
                        "2" => json_body("pms/metadata-movie-2.json"),
                        _ => html_not_found(),
                    })
                },
            ),
        )
        .route(
            "/library/metadata/1",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                let gate = Arc::clone(&p.metadata_gate);
                let _open = gate.lock().await;
                let hidden = h
                    .get("x-plex-token")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|t| p.hidden.lock().expect("hidden").iter().any(|h| h == t));
                let viewer = viewer_token(&h);
                let slow = p
                    .slow_items
                    .lock()
                    .expect("slow items")
                    .iter()
                    .find(|(t, _)| h.get("x-plex-token").is_some_and(|v| v == t.as_str()))
                    .map(|(_, d)| *d);
                if let Some(delay) = slow {
                    tokio::time::sleep(delay).await;
                }
                let view = p.view(&token_of(&h), "1");
                let sdr = p.sdr.load(std::sync::atomic::Ordering::SeqCst);
                answer(&p, &uri, &h, || {
                    if hidden {
                        html_not_found()
                    } else if viewer {
                        item_body("pms/t4c-metadata-movie-1-Bs.json", false, view)
                    } else {
                        item_body("pms/metadata-movie-1.json", sdr, view)
                    }
                })
            }),
        )
        .route(
            "/:/scrobble",
            get(
                |State(p): State<Pms>,
                 Query(q): Query<HashMap<String, String>>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let token = token_of(&h);
                    let key = q.get("key").cloned().unwrap_or_default();
                    let hidden = key != "1" || p.hidden.lock().expect("hidden").contains(&token);
                    answer(&p, &uri, &h, || {
                        if hidden {
                            return mark_not_found();
                        }
                        // F21, F22: one more view, the resume point cleared.
                        p.change_view(&token, &key, |view| {
                            view.count += 1;
                            view.offset = None;
                            view.last_viewed_at = Some(VIEWED_AT);
                        });
                        StatusCode::OK.into_response()
                    })
                },
            ),
        )
        .route(
            "/:/unscrobble",
            get(
                |State(p): State<Pms>,
                 Query(q): Query<HashMap<String, String>>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let token = token_of(&h);
                    let key = q.get("key").cloned().unwrap_or_default();
                    let hidden = key != "1" || p.hidden.lock().expect("hidden").contains(&token);
                    answer(&p, &uri, &h, || {
                        if hidden {
                            return mark_not_found();
                        }
                        // F22: count, resume point and time all cleared.
                        p.change_view(&token, &key, |view| *view = View::default());
                        StatusCode::OK.into_response()
                    })
                },
            ),
        )
        .route(
            "/photo/:/transcode",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                answer(&p, &uri, &h, || {
                    (
                        [("content-type", "image/jpeg")],
                        vec![0xff_u8, 0xd8, 0xff, 0xd9],
                    )
                        .into_response()
                })
            }),
        )
        .route(
            "/status/sessions",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                let listed: Vec<String> = if p.unlisted.load(std::sync::atomic::Ordering::SeqCst) {
                    Vec::new()
                } else {
                    p.listed.lock().expect("listed").iter().cloned().collect()
                };
                let lan = p.listed_lan.load(std::sync::atomic::Ordering::SeqCst);
                answer(&p, &uri, &h, || status_body(&listed, lan))
            }),
        )
        .route(
            "/video/:/transcode/universal/decision",
            get(
                |State(p): State<Pms>,
                 Query(q): Query<HashMap<String, String>>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let gate = Arc::clone(&p.decision_gate);
                    let _open = gate.lock().await;
                    let remote = h.get("x-forwarded-for").is_some_and(|v| v == REMOTE);
                    let asked_direct = uri.query().is_some_and(|q| q.contains("directPlay=1"));
                    let direct =
                        asked_direct && p.direct_play.load(std::sync::atomic::Ordering::SeqCst);
                    let refusal = *p.direct_decision.lock().expect("direct decision");
                    let session = q.get("session").cloned().unwrap_or_default();
                    answer(&p, &uri, &h, || {
                        if let Some(name) = refusal.filter(|_| asked_direct && !remote) {
                            return json_body(name);
                        }
                        if direct && !remote {
                            p.direct_sessions
                                .lock()
                                .expect("direct sessions")
                                .insert(session);
                            return direct_play_decision();
                        }
                        json_body(if remote {
                            "pms-playback/decision-remote-refused.json"
                        } else {
                            "pms-playback/decision-no-subtitles.json"
                        })
                    })
                },
            ),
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
            "/library/parts/{id}/{stamp}/{file}",
            get(|State(p): State<Pms>, uri: Uri, h: HeaderMap| async move {
                let total = *p.part_total.lock().expect("part total");
                let path = uri.path().to_owned();
                let pass = p.pass_refused.load(std::sync::atomic::Ordering::SeqCst);
                answer(&p, &uri, &h, || {
                    if path != PART_KEY {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    if pass {
                        return (
                            StatusCode::FORBIDDEN,
                            [("content-type", "text/plain")],
                            fixture("pms-playback/part-remote-pass-refused-Bs.txt"),
                        )
                            .into_response();
                    }
                    part_range(&h, total)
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
            get(
                |State(p): State<Pms>,
                 Query(q): Query<HashMap<String, String>>,
                 uri: Uri,
                 h: HeaderMap| async move {
                    let token = token_of(&h);
                    let number = |name: &str| q.get(name).and_then(|v| v.parse::<i64>().ok());
                    let key = q.get("ratingKey").cloned().unwrap_or_default();
                    let session = q
                        .get("X-Plex-Session-Identifier")
                        .cloned()
                        .unwrap_or_default();
                    let (time, duration) = (number("time"), number("duration"));
                    // F37: a direct session is listed from its first
                    // timeline and leaves the list at `stopped`.
                    if p.direct_sessions
                        .lock()
                        .expect("direct sessions")
                        .contains(&session)
                    {
                        let mut listed = p.listed.lock().expect("listed");
                        if q.get("state").map(String::as_str) == Some("stopped") {
                            listed.remove(&session);
                        } else {
                            listed.insert(session.clone());
                        }
                    }
                    answer(&p, &uri, &h, || {
                        let (Some(time), Some(duration)) = (time, duration) else {
                            return json_body("pms-playback/timeline-playing.json");
                        };
                        if duration > 0 && time * 10 >= duration * 9 {
                            // F23: near the end Plex counts the view itself
                            // and drops the offset. The 90 % threshold, a
                            // `playing` timeline counting and once per Plex
                            // session are this fake's assumptions, not
                            // measurements (F23 captured one stopped 97 %).
                            let first = p.counted.lock().expect("counted").insert((
                                token.clone(),
                                key.clone(),
                                session,
                            ));
                            if first {
                                p.change_view(&token, &key, |view| {
                                    view.count += 1;
                                    view.offset = None;
                                    view.last_viewed_at = Some(VIEWED_AT);
                                });
                            }
                            json_body("pms/t4d-11-timeline-stopped-349220-Bs.json")
                        } else if duration > 0 && time * 50 >= duration {
                            // F20: a resume point (a position this early,
                            // like the captured 5 s, is ignored).
                            p.change_view(&token, &key, |view| {
                                view.offset = Some(time);
                                view.last_viewed_at = Some(VIEWED_AT);
                            });
                            json_body("pms/t4d-03-timeline-stopped-108006-Bs.json")
                        } else {
                            json_body("pms/t4d-03-timeline-playing-5000-Bs.json")
                        }
                    })
                },
            ),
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
    /// The user `login` belongs to.
    viewer: i64,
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
        self.call_as(self.login, method, uri, peer, headers, body)
            .await
    }

    /// A request under another login.
    async fn call_as(
        &self,
        login: &str,
        method: Method,
        uri: &str,
        peer: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>, Option<&'static str>) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {login}"));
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
        let code = response
            .extensions()
            .get::<ApiErrorCode>()
            .map(|c| c.code());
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
    /// A client's DELETE: an end still in progress answers 503 with
    /// `Retry-After`, and the client asks again.
    async fn release(&self, base: &str) -> StatusCode {
        for _ in 0..10 {
            let (status, headers, _, _) = self.call(Method::DELETE, base, VIEWER, &[], None).await;
            if status != StatusCode::SERVICE_UNAVAILABLE {
                return status;
            }
            assert!(headers.contains_key(header::RETRY_AFTER));
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        StatusCode::SERVICE_UNAVAILABLE
    }

    /// Wait until every session this node still holds has settled (its
    /// end phase, not a poll), then every Plex row must be settled. The
    /// bound only keeps a session that never ends from hanging the test.
    async fn settled(&self) {
        let held: Vec<_> = self
            .state()
            .sharing
            .plex_sessions
            .sessions
            .lock()
            .expect("plex sessions")
            .values()
            .cloned()
            .collect();
        for session in held {
            assert!(
                session.settled_within(END_BOUND).await,
                "Plex session {} did not settle",
                session.session_id
            );
        }
        assert_eq!(self.unsettled().await, 0, "Plex rows did not settle");
    }
}

async fn harness() -> Harness {
    harness_with(false).await
}

/// A harness whose movie 1 is SDR from the first catalogue read on.
async fn harness_with(sdr: bool) -> Harness {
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
    pms.sdr.store(sdr, std::sync::atomic::Ordering::SeqCst);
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
        viewer: viewer.id,
        import,
        locator,
        pms,
    }
}

/// A bystander's Plex link: removing the viewer's own link then leaves the
/// Plex switch on (it turns off with the last link).
async fn keep_plex_switch_on(h: &Harness) {
    let state = h.state();
    let user = state
        .store
        .create_user("plex-bystander", "fixture-hash", false)
        .await
        .expect("bystander");
    state
        .store
        .put_plex_account(&plurx_core::domain::PlexAccountLink {
            user_id: user.id,
            account_uuid: "bystander".into(),
            username: "plex-bystander".into(),
            token: state
                .sharing
                .key
                .seal_plex(
                    plurx_core::secrets::PlexSecret::Account {
                        user_id: user.id,
                        account_uuid: "bystander",
                    },
                    "bystander-token",
                )
                .expect("seal"),
            linked_at_ms: 1,
            last_checked_at_ms: 0,
            last_error: None,
        })
        .await
        .expect("bystander link");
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
    let status = h.release(&base).await;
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

    let status = h.release(&base).await;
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

/// The sweep's local hint sees an orphan's row, so it is still read and
/// swept after the Plex switch turns off; once it settles, the replica
/// shows none and the sweep owes no consistent read.
#[tokio::test]
async fn plex_source_sweep_still_ends_rows_after_the_switch_turns_off() {
    let h = harness().await;
    assert!(
        !h.state()
            .store
            .local_unsettled_plex_hint()
            .await
            .expect("hint"),
        "a node with no Plex rows"
    );
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-off")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let session_id = session_of(&answer);
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    h.state().sharing.plex_sessions.remove(session_id);
    rusqlite::Connection::open(h.receiver.path())
        .expect("writer")
        .execute(
            "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
            rusqlite::params![clock_ms() - 1, session.incarnation.to_string()],
        )
        .expect("lapse");
    h.state()
        .store
        .put_setting(PLEX_SOURCE_ENABLED, "false")
        .await
        .expect("switch off");
    assert!(h
        .state()
        .store
        .local_unsettled_plex_hint()
        .await
        .expect("hint"));

    let mut attempts = super::super::sweep::Attempts::new();
    super::super::sweep::sweep_once(h.state(), &mut attempts).await;
    assert_eq!(h.unsettled().await, 0, "the orphan was ended");
    assert!(!h
        .state()
        .store
        .local_unsettled_plex_hint()
        .await
        .expect("hint"));
}

/// Ending an orphan whose route moved to another owner epoch under us: the
/// retire is refused, so Plex is not told to stop it and the row is left to
/// whoever holds the route now. Ending it by its current owner and epoch
/// stops and settles it.
#[tokio::test]
async fn plex_source_sweep_end_now_sends_no_stop_when_the_retire_is_refused() {
    use plurx_core::sharing_plex_sessions::{PlexSessionState, UnsettledPlexSession};
    let h = harness().await;
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-moved")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let session_id = session_of(&answer);
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    h.state().sharing.plex_sessions.remove(session_id);
    let current = h
        .state()
        .store
        .unsettled_plex_sessions(16)
        .await
        .expect("rows")
        .into_iter()
        .find(|row| row.incarnation_id == session.incarnation)
        .expect("unsettled row");
    assert_ne!(current.state, PlexSessionState::Ending);
    let epoch = current.owner_epoch.expect("an owned route");
    // What this node read before the route's epoch moved on.
    let moved = UnsettledPlexSession {
        owner_epoch: Some(epoch + 1),
        ..current.clone()
    };
    let stops_of = |h: &Harness| -> usize {
        h.pms
            .asked(STOP)
            .iter()
            .filter(|stop| stop.contains(&session.incarnation.to_string()))
            .count()
    };

    super::super::sweep::end_now(h.state(), &moved, "superseded").await;
    assert_eq!(stops_of(&h), 0, "a refused retire tells Plex nothing");
    assert_eq!(h.unsettled().await, 1, "the row is left to its owner");

    super::super::sweep::end_now(h.state(), &current, "superseded").await;
    assert_eq!(stops_of(&h), 1);
    assert_eq!(h.unsettled().await, 0);
}

/// A predecessor still starting on this node (Plex has not answered its
/// decision yet) is registered, so a fresh Start from the same player ends
/// it through its own End: the predecessor is never published, Plex is
/// told to stop it, and only the fresh Start holds a session.
#[tokio::test]
async fn a_fresh_start_supersedes_a_predecessor_that_is_still_starting() {
    let h = Arc::new(harness().await);
    let hold = Arc::clone(&h.pms.decision_gate);
    let held = hold.lock().await;
    let first = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.start(VIEWER, &start_request("tv-racing")).await })
    };
    // The first Start is waiting on Plex's decision (the fake holds its
    // answer), and is already registered on this node.
    let mut first_incarnation = None;
    for _ in 0..400 {
        let rows = h
            .state()
            .store
            .unsettled_plex_sessions(16)
            .await
            .expect("rows");
        if let [row] = rows.as_slice() {
            if h.state().sharing.plex_sessions.owns(row.incarnation_id) {
                first_incarnation = Some(row.incarnation_id);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let first_incarnation = first_incarnation.expect("registered while starting");
    assert!(h.pms.asked(STOP).is_empty());

    let second = {
        let h = Arc::clone(&h);
        tokio::spawn(async move { h.start(VIEWER, &start_request("tv-racing")).await })
    };
    // The fresh Start asks the starting one to end; then Plex answers, and
    // the first, superseded, is abandoned rather than published.
    let starting = h
        .state()
        .sharing
        .plex_sessions
        .by_incarnation(first_incarnation)
        .expect("registered while starting");
    for _ in 0..400 {
        if starting.ending.is_cancelled() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(starting.ending.is_cancelled());
    drop(starting);
    drop(held);
    let (status, answer, code) = second.await.expect("second start");
    assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
    let (status, _, code) = first.await.expect("first start");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{code:?}");
    assert!(!h.state().sharing.plex_sessions.owns(first_incarnation));
    assert!(h
        .pms
        .asked(STOP)
        .iter()
        .any(|stop| stop.contains(&first_incarnation.to_string())));
    assert_eq!(h.unsettled().await, 1);
}

/// Gap 1: a selection change tells the client to start afresh from the
/// same player. That fresh Start supersedes the live session (stopped in
/// Plex, its route ended) instead of answering 429, and an exact retry of
/// it still replays its answer.
#[tokio::test]
async fn a_fresh_start_from_the_same_player_supersedes_the_live_session() {
    let h = harness().await;
    let (status, first, code) = h.start(VIEWER, &start_request("tv-same")).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {first}");
    let first_session = session_of(&first);
    let first_incarnation = h
        .state()
        .sharing
        .plex_sessions
        .get(first_session)
        .expect("registered")
        .incarnation;

    // New request id, same playback id: a fresh Start from the same player.
    let second_request = start_request("tv-same");
    let (status, second, code) = h.start(VIEWER, &second_request).await;
    assert_eq!(status, StatusCode::OK, "{code:?} {second}");
    let second_session = session_of(&second);
    assert_ne!(second_session, first_session);

    // The first was stopped in Plex before the second started, and is gone.
    let stops = h.pms.asked(STOP);
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!(stops[0].contains(&first_incarnation.to_string()));
    assert!(h.state().sharing.plex_sessions.get(first_session).is_none());
    let (status, _, _, _) = h
        .call(
            Method::GET,
            &format!("/api/v1/hls/{first_session}/index.m3u8"),
            VIEWER,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let route = crate::media_sessions::read_media_session_route(
        &*h.state().store,
        crate::media_sessions::RouteReadSite::Verdict,
        &first_session.to_string(),
    )
    .await
    .expect("route read")
    .expect("route");
    assert_eq!(route.terminal_reason.as_deref(), Some("superseded"));
    // Only the second still holds the import's budget.
    assert_eq!(h.unsettled().await, 1);

    // An exact retry of the second replays it; nothing new reaches Plex.
    let (status, replay, _) = h.start(VIEWER, &second_request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay, second);
    assert_eq!(
        h.pms.asked("/video/:/transcode/universal/start.m3u8").len(),
        2
    );
    assert_eq!(h.pms.asked(STOP).len(), 1);

    // Another player of the same viewer is not superseded.
    let (status, other, _) = h.start(VIEWER, &start_request("tv-other")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(h
        .state()
        .sharing
        .plex_sessions
        .get(second_session)
        .is_some());
    assert!(h
        .state()
        .sharing
        .plex_sessions
        .get(session_of(&other))
        .is_some());
}

/// Gap 2: the activity clock. A session no request touches ends `expired`
/// after the VOD lease timeout through the normal End (stop, stopped
/// timeline, settle); a touched or still-downloading one does not.
#[tokio::test]
async fn an_idle_plex_session_ends_and_settles_and_a_touched_one_does_not() {
    let h = harness().await;
    let (status, answer, code) = h.start(VIEWER, &start_request("tv-idle")).await;
    assert_eq!(status, StatusCode::OK, "{code:?}");
    let session_id = session_of(&answer);
    let base = format!("/api/v1/hls/{session_id}");
    let session = h
        .state()
        .sharing
        .plex_sessions
        .get(session_id)
        .expect("registered");
    let second = Duration::from_secs(1);
    let started = session.last_activity();
    assert!(!session.idle_at(started + IDLE_TIMEOUT));
    assert!(session.idle_at(started + IDLE_TIMEOUT + second));
    // An open body keeps it, however long it stays open.
    let open = session.open_body();
    assert!(!session.idle_at(started + IDLE_TIMEOUT * 10));
    drop(open);

    // A request touches it: the deadline moves with it. The viewer fetched
    // its first segment, so the session has a position (playback §6).
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (status, _, _, _) = h
        .call(Method::GET, &format!("{base}/seg0.ts"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _, _) = h
        .call(Method::GET, &format!("{base}/status"), VIEWER, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let touched = session.last_activity();
    assert!(touched > started);
    assert!(session
        .tick(h.state(), touched + IDLE_TIMEOUT - second)
        .await
        .is_ok());
    assert!(session.serving(clock_ms()));
    assert!(h.pms.asked(STOP).is_empty());

    // Untouched past the timeout: it ends through the ordinary End.
    assert_eq!(
        session
            .tick(h.state(), touched + IDLE_TIMEOUT + second)
            .await,
        Err("expired")
    );
    h.settled().await;
    assert_eq!(h.pms.asked(STOP).len(), 1);
    assert!(h
        .pms
        .asked("/:/timeline")
        .iter()
        .any(|t| t.contains("state=stopped") && t.contains("time=0&")));
    assert!(h.state().sharing.plex_sessions.get(session_id).is_none());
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
}

/// T4b: the account a Plex title plays as.
mod accounts;

/// T5: failure reasons and the rejected import token.
mod failures;

/// T3b-3a: direct play proxied from Plex's part bytes.
mod direct;

/// Gap 3: the pre-session decision for a Plex file, through the public
/// router, then the Start it describes.
mod decision {
    use super::*;

    pub(super) fn decision_uri(h: &Harness, query: &str) -> String {
        format!(
            "/api/v1/shared/imports/{}/files/{}/decision{query}",
            h.import, h.locator
        )
    }

    pub(super) fn caps() -> Value {
        json!({"caps": start_request("caps")["caps"]})
    }

    pub(super) async fn decide(
        h: &Harness,
        query: &str,
    ) -> (StatusCode, Value, Option<&'static str>) {
        let (status, _, bytes, code) = h
            .call(
                Method::POST,
                &decision_uri(h, query),
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                Some(&caps()),
            )
            .await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            code,
        )
    }

    #[tokio::test]
    async fn a_plex_decision_describes_the_plex_transcode_and_its_start_plays() {
        let h = harness().await;
        let (status, decision, code) = decide(&h, "?audio=1&subtitle=-1").await;
        assert_eq!(status, StatusCode::OK, "{code:?} {decision}");
        let sessions = h.start_uri();
        assert_eq!(decision["method"], json!("transcode"));
        assert_eq!(decision["delivery"]["mode"], json!("transcode"));
        assert_eq!(decision["delivery"]["sessions_url"], json!(sessions));
        assert_eq!(decision["delivery"]["audio"], json!(1));
        assert_eq!(decision["play_url"], json!(sessions));
        assert_eq!(decision["container"], json!("mpegts"));
        assert_eq!(decision["delivered_dynamic_range"], json!("sdr"));
        assert_eq!(decision["preserve_dolby_vision"], json!(false));
        assert_eq!(decision["convert_dolby_vision"], json!(false));
        assert_eq!(
            decision["delivered_audio"]["action"],
            json!({"kind": "encode", "codec": "aac", "channels": 2,
                   "bitrate_kbps": 160, "sample_rate": 48000})
        );
        assert_eq!(decision["markers"], json!([]));
        assert!(decision.get("quality_candidates").is_none());
        assert_eq!(decision["selection"]["audio_index"], json!(1));
        assert_eq!(decision["selection"]["subtitle_index"], Value::Null);
        assert_eq!(
            decision["selection"]["subtitle_requires_burn_in"],
            json!(false)
        );
        let ladder = decision["ladder"].as_array().expect("ladder");
        assert!(!ladder.is_empty());
        assert!(ladder
            .iter()
            .all(|rung| rung["height"].as_i64().is_some_and(|h| h <= 2160)));
        assert!(decision["subtitles"]
            .as_array()
            .expect("subtitles")
            .iter()
            .all(|track| track["native"] == json!(false)));
        // The file and reference are the locator's, and the source the
        // catalogue's: Plex's own HDR10 HEVC original.
        assert_eq!(decision["reference"]["file_id"], decision["file_id"]);
        assert_eq!(decision["source"]["video_codec"], json!("hevc"));
        assert_eq!(decision["source"]["hdr"], json!("hdr10"));
        // No transcoder was asked: the decision is catalogue facts only.
        assert!(h.pms.asked("/video/:/transcode/").is_empty());

        // `force=transcode` is accepted and changes nothing.
        let (status, forced, _) = decide(&h, "?audio=1&subtitle=-1&force=transcode").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(forced, decision);
        // A track the Start could not map is refused as the Start refuses it.
        let (status, _, code) = decide(&h, "?audio=7").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(code, Some("sharing_invalid_request"));

        // Then the Start the decision describes plays.
        let (status, answer, code) = h.start(VIEWER, &start_request("tv-decided")).await;
        assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
        assert_eq!(answer["vod"], json!(true));
    }

    /// Every client asks `force=original` when the viewer's saved quality
    /// is Original. Plex offers no original yet: the same transcode
    /// answers, saying so, and its Start (no height) plays at the source's
    /// height.
    #[tokio::test]
    async fn an_original_ask_is_answered_with_the_transcode_and_its_start_plays() {
        let h = harness().await;
        let (status, plain, code) = decide(&h, "?audio=1&subtitle=-1").await;
        assert_eq!(status, StatusCode::OK, "{code:?} {plain}");
        let (status, original, code) = decide(&h, "?audio=1&subtitle=-1&force=original").await;
        assert_eq!(status, StatusCode::OK, "{code:?} {original}");
        assert_eq!(original["method"], json!("transcode"));
        assert_eq!(original["play_url"], json!(h.start_uri()));
        assert_eq!(original["delivery"], plain["delivery"]);
        assert_eq!(original["delivered_audio"], plain["delivered_audio"]);
        let reasons = original["reasons"].as_array().expect("reasons");
        assert!(reasons.iter().any(|r| {
            r.as_str()
                .is_some_and(|r| r.contains("original is not offered"))
        }));
        // The rest of the decision is the plain transcode's.
        let mut without_reasons = original.clone();
        without_reasons["reasons"] = plain["reasons"].clone();
        assert_eq!(without_reasons, plain);

        // An unknown force is refused, as a malformed request.
        let (status, _, code) = decide(&h, "?force=sideways").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(code, Some("sharing_invalid_request"));

        // The Start an Original viewer sends carries no height: it plays at
        // the source's height (the fixture's part is 1080p), not a rung below.
        let mut request = start_request("tv-original");
        request["height"] = Value::Null;
        request["quality_auto"] = json!(false);
        let (status, answer, code) = h.start(VIEWER, &request).await;
        assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
        let asked = h.pms.asked("/video/:/transcode/universal/start.m3u8");
        assert_eq!(asked.len(), 1);
        assert!(
            asked[0].contains("videoResolution=1920x1080"),
            "{}",
            asked[0]
        );
    }

    #[tokio::test]
    async fn a_shared_server_viewer_without_a_link_is_refused_typed_before_starting() {
        let h = harness().await;
        // A viewer with no Plex link of their own (T4c): plex.tv is not
        // asked, and nothing is read with the importer's token for them.
        keep_plex_switch_on(&h).await;
        h.state()
            .store
            .delete_plex_account(h.viewer)
            .await
            .expect("unlink");
        rusqlite::Connection::open(h.receiver.path())
            .expect("writer")
            .execute(
                "UPDATE sharing_plex_imports SET owner_kind='shared', linked_user_id=linked_user_id+1000 WHERE import_id=?1",
                rusqlite::params![h.import.to_string()],
            )
            .expect("shared server");
        let (status, _, code) = decide(&h, "").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_link_required"));
        // The Start answers the same, and Plex is never asked.
        let (status, _, code) = h.start(VIEWER, &start_request("tv-unlinked")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_link_required"));
        assert!(h.pms.asked("/video/:/transcode/").is_empty());

        // Forwarding headers from an untrusted peer: the Start's refusal too.
        rusqlite::Connection::open(h.receiver.path())
            .expect("writer")
            .execute(
                "UPDATE sharing_plex_imports SET owner_kind='owned' WHERE import_id=?1",
                rusqlite::params![h.import.to_string()],
            )
            .expect("owned server");
        let (status, _, _, code) = h
            .call(
                Method::POST,
                &decision_uri(&h, ""),
                VIEWER,
                &[
                    (header::CONTENT_TYPE.as_str(), "application/json"),
                    ("x-forwarded-for", REMOTE),
                ],
                Some(&caps()),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_address_unverified"));
    }
}

mod forwarding {
    //! T3b-2b: a request that reaches a node other than the session's owner
    //! is forwarded to the owner over the authenticated cluster hop.
    //!
    //! A two-node cluster with signed member requests needs the isolated
    //! Linux namespace Cinema's forwarding fixture runs in, so the hop is
    //! tested in its two halves on one node: the owner's handler for an
    //! authenticated envelope (`answer_plex`, which every signed hop reaches)
    //! and the edge's decision through the public router, with the route
    //! moved to an owner this node cannot reach. The signature check itself
    //! is the one Cinema's hop uses; here an unsigned or forged envelope
    //! posted to the internal path must be refused.

    use std::time::Instant;

    use super::*;
    use crate::http::peer_transport;
    use crate::http::shared_receiver_playback::forwarding::{
        answer_plex, plex_control_round_trip, PlexForwardEnvelope, PlexForwardOperation,
        PLEX_CONTROL_PATH, PLEX_FORWARD_PATH,
    };
    use crate::media_sessions::{read_media_session_route, RouteReadSite};
    use plurx_core::domain::MediaSessionRoute;

    /// What node B computed for the viewer and carried on the hop.
    fn viewer() -> std::net::IpAddr {
        VIEWER.parse().expect("viewer")
    }

    pub(super) async fn route(h: &Harness, session: Uuid) -> MediaSessionRoute {
        read_media_session_route(
            &*h.state().store,
            RouteReadSite::Verdict,
            &session.to_string(),
        )
        .await
        .expect("route read")
        .expect("route")
    }

    pub(super) fn hop(
        route: &MediaSessionRoute,
        operation: PlexForwardOperation,
    ) -> PlexForwardEnvelope {
        PlexForwardEnvelope::to_owner(
            route,
            viewer(),
            operation,
            Instant::now() + Duration::from_secs(5),
        )
        .expect("a valid hop")
    }

    pub(super) async fn owner(
        h: &Harness,
        wire: PlexForwardEnvelope,
    ) -> Option<(StatusCode, Vec<u8>)> {
        let response = answer_plex(h.state(), wire, Instant::now() + Duration::from_secs(5))
            .await
            .ok()?;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        Some((status, body.to_vec()))
    }

    fn resource(relative: &str) -> PlexForwardOperation {
        PlexForwardOperation::Resource {
            relative: relative.to_owned(),
        }
    }

    fn control_body(answer: &Value, sequence: u64, demand: &str) -> String {
        json!({
            "protocol": crate::playback_control::PROTOCOL_V1,
            "generation": answer["control"]["generation"],
            "control_epoch": answer["control"]["control_epoch"],
            "client_instance_id": "5f0c1a52-4d8e-4a43-9b8e-0a6d1c2b3e4f",
            "sequence": sequence, "demand": demand,
            "position_ms": 0, "buffered_from_ms": 0, "buffered_through_ms": 4000,
            "playback_rate": 1.0, "render_state": "rendering", "seek_target_ms": null,
            "observed_download_bps": null,
            "selection": {"quality": {"mode": "original"}, "audio_track": null,
                          "subtitle": {"mode": "off", "track": null}, "audio_offset_ms": 0,
                          "codec": "auto", "dynamic_range": "auto"},
            "capabilities": null, "observation": null, "acknowledgement": null,
            "supported_actions": [], "intent": null
        })
        .to_string()
    }

    /// One control exchange over the hop, as the edge would relay it.
    async fn relayed_control(
        h: &Harness,
        route: &MediaSessionRoute,
        answer: &Value,
        sequence: u64,
    ) -> Option<StatusCode> {
        let canonical_body = control_body(answer, sequence, "active");
        let response = answer_plex(
            h.state(),
            hop(
                route,
                PlexForwardOperation::Control {
                    canonical_body: canonical_body.clone(),
                },
            ),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .ok()?;
        plex_control_round_trip(response, route, &canonical_body)
            .await
            .ok()
            .map(|relayed| relayed.status())
    }

    #[tokio::test]
    async fn the_owner_serves_a_forwarded_session_as_if_it_arrived_directly() {
        let h = harness().await;
        let (status, answer, code) = h.start(VIEWER, &start_request("tv-hop")).await;
        assert_eq!(status, StatusCode::OK, "{code:?}");
        let session = session_of(&answer);
        let route = route(&h, session).await;

        let (status, master) = owner(&h, hop(&route, resource("master.m3u8")))
            .await
            .expect("master");
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(master)
            .expect("text")
            .starts_with("#EXTM3U"));
        let (status, index) = owner(&h, hop(&route, resource("index.m3u8")))
            .await
            .expect("index");
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(index).expect("text").contains("seg45.ts"));
        let (status, segment) = owner(&h, hop(&route, resource("seg0.ts")))
            .await
            .expect("segment");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(segment.len(), 188 * 4);
        // Plex sees the viewer, never the forwarding node.
        let segments = h.pms.forwarded("/video/:/transcode/universal/session/");
        assert_eq!(segments.len(), 2);
        assert!(segments
            .iter()
            .all(|(_, forwarded)| forwarded.as_deref() == Some(VIEWER)));
        // The owner's segment bound holds on the hop too: no Plex call.
        let (status, _) = owner(&h, hop(&route, resource("seg46.ts")))
            .await
            .expect("unlisted segment");
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/session/").len(),
            2
        );

        let (status, body) = owner(&h, hop(&route, PlexForwardOperation::Status))
            .await
            .expect("status");
        assert_eq!(status, StatusCode::OK);
        let body: Value = serde_json::from_slice(&body).expect("status");
        assert_eq!(body["status"]["final"], json!(true));

        // Control: the owner's answers are ones the edge may pass on.
        assert_eq!(
            relayed_control(&h, &route, &answer, 3).await,
            Some(StatusCode::OK)
        );
        // A sequence below the fence: a typed refusal a control client knows.
        assert_eq!(
            relayed_control(&h, &route, &answer, 2).await,
            Some(StatusCode::CONFLICT)
        );
        // An owner answer outside the control error pairs is never relayed.
        let foreign = crate::http::hls::control_error(
            StatusCode::CONFLICT,
            "sharing_plex_viewer_address_unverified",
            "not a control error",
            None,
            None,
            None,
            None,
        );
        assert!(
            plex_control_round_trip(foreign, &route, &control_body(&answer, 4, "active"))
                .await
                .is_err()
        );

        // DELETE ends the session; Plex is stopped once and the row settles.
        // The owner answers 204 once access has ended, or 503 with
        // `Retry-After` while the end is still being written (store writes
        // on a loaded host can outlast its 4 s wait). A client asks again
        // after that; the test waits on the session's end phase instead.
        let session = h
            .state()
            .sharing
            .plex_sessions
            .get(session_of(&answer))
            .expect("registered");
        let (status, _) = owner(&h, hop(&route, PlexForwardOperation::End))
            .await
            .expect("end");
        if status == StatusCode::SERVICE_UNAVAILABLE {
            assert!(session.retired(END_BOUND).await);
        } else {
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        h.settled().await;
        assert_eq!(h.pms.asked(STOP).len(), 1);
    }

    #[tokio::test]
    async fn a_hop_for_another_incarnation_or_owner_epoch_is_refused() {
        let h = harness().await;
        let (status, answer, code) = h.start(VIEWER, &start_request("tv-epoch")).await;
        assert_eq!(status, StatusCode::OK, "{code:?}");
        let route = route(&h, session_of(&answer)).await;
        let stale = hop(&route, resource("seg0.ts")).with_epoch(route.owner_epoch + 1);
        assert!(owner(&h, stale).await.is_none());
        let other = hop(&route, resource("seg0.ts")).with_incarnation(Uuid::new_v4());
        assert!(owner(&h, other).await.is_none());
        let end = hop(&route, PlexForwardOperation::End).with_epoch(route.owner_epoch + 1);
        assert!(owner(&h, end).await.is_none());
        // Nothing reached Plex, and the session still serves.
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/session/").len(),
            1
        );
        assert!(h
            .state()
            .sharing
            .plex_sessions
            .get(session_of(&answer))
            .is_some_and(|s| s.serving(clock_ms())));
    }

    #[tokio::test]
    async fn forged_hops_and_forwarding_headers_on_public_requests_are_refused() {
        let h = harness().await;
        let (status, answer, code) = h.start(VIEWER, &start_request("tv-forged")).await;
        assert_eq!(status, StatusCode::OK, "{code:?}");
        let session = session_of(&answer);
        let base = format!("/api/v1/hls/{session}");
        let route = route(&h, session).await;

        // An envelope posted to the internal paths without a member's exact
        // request signature, or with a forged one, is never served.
        for (path, operation) in [
            (PLEX_FORWARD_PATH, resource("seg0.ts")),
            (PLEX_CONTROL_PATH, PlexForwardOperation::End),
        ] {
            let body = serde_json::to_vec(&hop(&route, operation)).expect("envelope");
            for forged in [false, true] {
                let mut request = Request::builder().method(Method::POST).uri(path);
                if forged {
                    request = request
                        .header(peer_transport::NODE_HEADER, "node-forged")
                        .header(peer_transport::TARGET_HEADER, h.state().node_id.as_str())
                        .header(peer_transport::TIMESTAMP_HEADER, clock_ms().to_string())
                        .header(peer_transport::NONCE_HEADER, Uuid::new_v4().to_string())
                        .header(peer_transport::SIGNATURE_HEADER, "0".repeat(128));
                }
                let mut request = request.body(Body::from(body.clone())).expect("request");
                request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
                    VIEWER.parse().expect("peer"),
                    40_000,
                )));
                let response = crate::http::router(h.state().clone())
                    .oneshot(request)
                    .await
                    .expect("response");
                assert!(
                    matches!(
                        response.status(),
                        StatusCode::UNAUTHORIZED | StatusCode::SERVICE_UNAVAILABLE
                    ),
                    "{path} forged={forged}: {}",
                    response.status()
                );
            }
        }
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/session/").len(),
            1
        );
        assert!(h.pms.asked(STOP).is_empty());

        // A forwarding header from a peer that is not a trusted proxy is
        // refused on the owner's public path, as Start refuses it.
        let (status, _, _, code) = h
            .call(
                Method::GET,
                &format!("{base}/seg0.ts"),
                VIEWER,
                &[("x-forwarded-for", REMOTE)],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_address_unverified"));
        let (status, _, body, _) = h
            .call(
                Method::POST,
                &format!("{base}/control"),
                VIEWER,
                &[("forwarded", "for=1.1.1.1")],
                Some(&serde_json::from_str(&control_body(&answer, 1, "active")).expect("json")),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error: crate::playback_control::ControlErrorBody =
            serde_json::from_slice(&body).expect("control error");
        assert!(error.is_valid_for_status(400));
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/session/").len(),
            1
        );
    }

    /// This node becomes the edge: it holds no session for the route, whose
    /// owner is a node it cannot reach.
    pub(super) async fn owned_elsewhere(h: &Harness, session: Uuid, route: &MediaSessionRoute) {
        h.state().sharing.plex_sessions.remove(session);
        rusqlite::Connection::open(h.receiver.path())
            .expect("writer")
            .execute(
                "UPDATE media_sessions SET owner_node_id='node-unreachable' WHERE incarnation_id=?1",
                rusqlite::params![route.incarnation_id],
            )
            .expect("move owner");
    }

    #[tokio::test]
    async fn the_edge_forwards_only_live_routes_and_answers_an_unreachable_owner_as_unavailable() {
        let h = harness().await;
        let (status, answer, code) = h.start(VIEWER, &start_request("tv-edge")).await;
        assert_eq!(status, StatusCode::OK, "{code:?}");
        let session = session_of(&answer);
        let base = format!("/api/v1/hls/{session}");
        let route = route(&h, session).await;
        owned_elsewhere(&h, session, &route).await;

        // Refused at the edge before any hop.
        let (status, _, _, code) = h
            .call(
                Method::GET,
                &format!("{base}/index.m3u8"),
                VIEWER,
                &[("x-real-ip", REMOTE)],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, Some("sharing_plex_viewer_address_unverified"));

        // A live route is forwarded; an owner that cannot be reached is
        // answered as unavailable, never by Local HLS.
        let (status, headers, _, _) = h
            .call(
                Method::GET,
                &format!("{base}/index.m3u8"),
                VIEWER,
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers.get(header::RETRY_AFTER).map(|v| v.as_bytes()),
            Some(&b"1"[..])
        );
        let (status, _, body, _) = h
            .call(
                Method::POST,
                &format!("{base}/control"),
                VIEWER,
                &[],
                Some(&serde_json::from_str(&control_body(&answer, 1, "active")).expect("json")),
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let error: crate::playback_control::ControlErrorBody =
            serde_json::from_slice(&body).expect("control error");
        assert_eq!(error.code, "control_unavailable");
        assert!(error.is_valid_for_status(503));
        let (status, _, _, _) = h.call(Method::DELETE, &base, VIEWER, &[], None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

        // A lapsed owner's route can never renew again (the store requires a
        // live lease): it answers as ended, with no hop, and the sweep
        // settles it.
        rusqlite::Connection::open(h.receiver.path())
            .expect("writer")
            .execute(
                "UPDATE media_sessions SET lease_expires_at_ms=?1 WHERE incarnation_id=?2",
                rusqlite::params![clock_ms() - 1, route.incarnation_id],
            )
            .expect("lapse");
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
        let (status, _, body, _) = h
            .call(
                Method::POST,
                &format!("{base}/control"),
                VIEWER,
                &[],
                Some(&serde_json::from_str(&control_body(&answer, 1, "active")).expect("json")),
            )
            .await;
        assert_eq!(status, StatusCode::GONE);
        let error: crate::playback_control::ControlErrorBody =
            serde_json::from_slice(&body).expect("control error");
        assert_eq!(error.code, "session_ended");
        // Plex was asked nothing after Start.
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/session/").len(),
            1
        );
    }
}

/// Make-before-break successors (playback §5.2, T3b-3c), through the public
/// router against the fake Plex server.
mod successors {
    use std::time::Instant;

    use super::*;
    use crate::playback_control::PROTOCOL_V1;

    const CLIENT: &str = "6a1d2b3c-4d5e-4f60-8a7b-9c0d1e2f3a4b";

    /// One control exchange from a player at `height`, accepting the shared
    /// successor; `dual` is its `dual_player_preparation`.
    pub(super) fn exchange(
        answer: &Value,
        sequence: u64,
        height: i64,
        dual: bool,
        ack: Option<Value>,
    ) -> Value {
        json!({
            "protocol": PROTOCOL_V1,
            "generation": answer["control"]["generation"],
            "control_epoch": answer["control"]["control_epoch"],
            "client_instance_id": CLIENT,
            "sequence": sequence, "demand": "active",
            "position_ms": 0, "buffered_from_ms": 0, "buffered_through_ms": 4000,
            "playback_rate": 1.0, "render_state": "rendering", "seek_target_ms": null,
            "observed_download_bps": null,
            "selection": {"quality": {"mode": "manual", "height": height}, "audio_track": 1,
                          "subtitle": {"mode": "off", "track": null}, "audio_offset_ms": 0,
                          "codec": "auto", "dynamic_range": "auto"},
            "capabilities": {"platform": "web", "max_height": 2160, "codecs": ["h264"],
                             "dynamic_ranges": ["sdr"], "dual_player_preparation": dual},
            "observation": null, "acknowledgement": ack,
            "supported_actions": ["prepare_replacement", "shared_prepare_replacement"],
            "intent": null
        })
    }

    pub(super) fn ack(action_id: &str, state: &str) -> Value {
        json!({"action_id": action_id, "state": state, "buffered_through_ms": 4000,
               "committed_media_origin_ms": 0, "first_frame_unix_ms": clock_ms()})
    }

    /// A control exchange through the public router: status and body.
    pub(super) async fn control(h: &Harness, session: Uuid, body: &Value) -> (StatusCode, Vec<u8>) {
        let (status, _, bytes, _) = h
            .call(
                Method::POST,
                &format!("/api/v1/hls/{session}/control"),
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                Some(body),
            )
            .await;
        (status, bytes)
    }

    fn json_of(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).expect("control answer")
    }

    /// A started session, and the client's first exchange (its own ask).
    pub(super) async fn playing(h: &Harness, player: &str) -> (Value, Uuid) {
        let (status, answer, code) = h.start(VIEWER, &start_request(player)).await;
        assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
        let session = session_of(&answer);
        let (status, body) = control(h, session, &exchange(&answer, 1, 720, true, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_of(&body)["delivery"]["preparation"], json!("none"));
        (answer, session)
    }

    /// Ask for `height` from `sequence` on until the answer leaves
    /// `staging`, as a client re-asks: the answer, and the sequence it came
    /// at. [`END_BOUND`] only keeps a successor that never publishes from
    /// hanging the test; how many asks that takes depends on the machine.
    pub(super) async fn ask_until_settled(
        h: &Harness,
        answer: &Value,
        session: Uuid,
        mut sequence: u64,
        height: i64,
    ) -> (Value, u64) {
        let deadline = tokio::time::Instant::now() + END_BOUND;
        while tokio::time::Instant::now() < deadline {
            let (status, body) =
                control(h, session, &exchange(answer, sequence, height, true, None)).await;
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            let body = json_of(&body);
            if body["delivery"]["preparation"] != json!("staging") {
                return (body, sequence);
            }
            sequence += 1;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the successor never left staging");
    }

    pub(super) fn offered(answer: &Value) -> (String, Uuid) {
        assert_eq!(
            answer["delivery"]["preparation"],
            json!("offered"),
            "{answer}"
        );
        let action = &answer["action"];
        assert_eq!(action["type"], json!("prepare"), "{answer}");
        assert_eq!(action["media_origin_ms"], json!(0));
        (
            action["action_id"].as_str().expect("action id").to_owned(),
            Uuid::parse_str(action["session_id"].as_str().expect("session")).expect("uuid"),
        )
    }

    pub(super) fn incarnation(h: &Harness, session: Uuid) -> Uuid {
        h.state()
            .sharing
            .plex_sessions
            .get(session)
            .expect("registered")
            .incarnation
    }

    pub(super) fn stopped(h: &Harness, incarnation: Uuid) -> bool {
        h.pms
            .asked(STOP)
            .iter()
            .any(|stop| stop.contains(&incarnation.to_string()))
    }

    /// How many timeline reports Plex saw in `state`.
    fn timelines(h: &Harness, state: &str) -> usize {
        h.pms
            .asked("/:/timeline")
            .iter()
            .filter(|report| report.contains(state))
            .count()
    }

    /// Wait until the session has left the registry and its row settled.
    /// The session reached its settled phase: it has left the registry and
    /// its row is settled.
    async fn gone(h: &Harness, session: Uuid, incarnation: Uuid) {
        if let Some(held) = h.state().sharing.plex_sessions.get(session) {
            assert!(
                held.settled_within(END_BOUND).await,
                "session {session} did not end and settle"
            );
        }
        assert!(h.state().sharing.plex_sessions.get(session).is_none());
        let unsettled = h
            .state()
            .store
            .unsettled_plex_sessions(16)
            .await
            .expect("rows");
        assert!(!unsettled
            .iter()
            .any(|row| row.incarnation_id == incarnation));
    }

    #[tokio::test]
    async fn a_successor_is_staged_offered_and_committed_and_its_predecessor_stops() {
        let h = harness().await;
        let (answer, predecessor) = playing(&h, "tv-switch").await;
        let predecessor_incarnation = incarnation(&h, predecessor);

        // A changed ask stages a successor at once, then offers it.
        let (status, body) = control(&h, predecessor, &exchange(&answer, 2, 480, true, None)).await;
        assert_eq!(status, StatusCode::OK);
        let first = json_of(&body)["delivery"]["preparation"].clone();
        assert!(
            first == json!("staging") || first == json!("offered"),
            "{first}"
        );
        let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 3, 480).await;
        let (action_id, successor) = offered(&offer);
        assert_ne!(successor, predecessor);
        assert_eq!(
            offer["action"]["playlist_url"],
            json!(format!("/api/v1/hls/{successor}/master.m3u8"))
        );
        assert_eq!(
            offer["action"]["effective_selection"]["height"],
            json!(404),
            "the successor's own decided height"
        );
        // Every repeat of the offer carries the same action id.
        let (_, repeat) = control(
            &h,
            predecessor,
            &exchange(&answer, sequence + 1, 480, true, None),
        )
        .await;
        assert_eq!(offered(&json_of(&repeat)).0, action_id);
        // Two Plex sessions run; the successor is a third row of nothing.
        assert_eq!(h.unsettled().await, 2);
        let successor_incarnation = incarnation(&h, successor);
        let rows = h
            .state()
            .store
            .unsettled_plex_sessions(16)
            .await
            .expect("rows");
        assert_eq!(
            rows.iter()
                .find(|row| row.incarnation_id == successor_incarnation)
                .and_then(|row| row.predecessor),
            Some(predecessor_incarnation)
        );
        // The successor serves its own playlist before the commit, and is no
        // activity for anyone while uncommitted.
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(successor)
            .expect("successor");
        assert!(held.awaiting_commit());
        let before = held.last_activity();
        let (status, _, _, _) = h
            .call(
                Method::GET,
                &format!("/api/v1/hls/{successor}/index.m3u8"),
                VIEWER,
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(held.last_activity(), before);
        assert!(h.pms.asked(STOP).is_empty());
        // Plex sees the uncommitted successor paused; the predecessor, the
        // only one playing, never reports paused.
        let paused = timelines(&h, "state=paused");
        held.report(h.state()).await;
        assert!(timelines(&h, "state=paused") > paused);

        // The commit: the successor is the ordinary session, the predecessor
        // ends as superseded and Plex is told to stop it.
        let commit = exchange(
            &answer,
            sequence + 2,
            480,
            true,
            Some(ack(&action_id, "committed")),
        );
        let (status, committed) = control(&h, predecessor, &commit).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&committed)
        );
        assert!(!held.awaiting_commit());
        assert!(held.last_activity() > before);
        gone(&h, predecessor, predecessor_incarnation).await;
        assert!(stopped(&h, predecessor_incarnation));
        assert!(!stopped(&h, successor_incarnation));
        // Committed, it reports what the viewer watches.
        let playing_reports = timelines(&h, "state=playing");
        held.report(h.state()).await;
        assert!(timelines(&h, "state=playing") > playing_reports);
        let route = crate::media_sessions::read_media_session_route(
            &*h.state().store,
            crate::media_sessions::RouteReadSite::Verdict,
            &predecessor.to_string(),
        )
        .await
        .expect("route read")
        .expect("route");
        assert_eq!(route.terminal_reason.as_deref(), Some("superseded"));
        assert_eq!(h.unsettled().await, 1);
        assert!(held.serving(clock_ms()));

        // A lost commit answer replays exactly after the predecessor left;
        // a changed body under the same sequence is stale.
        let (status, replay) = control(&h, predecessor, &commit).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(replay, committed);
        let mut changed = commit.clone();
        changed["position_ms"] = json!(1000);
        changed["buffered_from_ms"] = json!(1000);
        changed["buffered_through_ms"] = json!(5000);
        let (status, _) = control(&h, predecessor, &changed).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn an_offer_says_how_long_it_is_kept_and_its_replayed_answer_does_not() {
        let h = harness().await;
        let (answer, predecessor) = playing(&h, "tv-deadline").await;
        let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 2, 480).await;
        let (action_id, _) = offered(&offer);
        let left = |answer: &Value| answer["action"]["expires_in_ms"].as_u64();
        let whole = super::super::successor::SUCCESSOR_DEADLINE.as_millis() as u64;
        let first = left(&offer).expect("time left");
        assert!(first > 0 && first <= whole, "{first}");

        // A progress report restates the offer with the time left now, from
        // the same deadline.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let report = exchange(
            &answer,
            sequence + 1,
            480,
            true,
            Some(json!({"action_id": action_id, "state": "metadata_ready"})),
        );
        let (status, body) = control(&h, predecessor, &report).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let reported = json_of(&body);
        assert_eq!(offered(&reported).0, action_id);
        assert!(left(&reported).expect("time left") < first);

        // Its kept answer is the same offer without a number that has aged.
        let (status, body) = control(&h, predecessor, &report).await;
        assert_eq!(status, StatusCode::OK);
        let mut expected = reported;
        expected["action"]
            .as_object_mut()
            .expect("action")
            .remove("expires_in_ms");
        assert_eq!(json_of(&body), expected);
    }

    /// The Start answer of a registered session, as its client holds it.
    fn start_answer(h: &Harness, session: Uuid) -> Value {
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(session)
            .expect("registered");
        serde_json::to_value(&held.hls().expect("published").start).expect("answer")
    }

    #[tokio::test]
    async fn a_committed_successor_stages_its_own_successor_for_a_changed_selection() {
        let h = harness().await;
        let (answer, predecessor) = playing(&h, "tv-again").await;
        let predecessor_incarnation = incarnation(&h, predecessor);
        let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 2, 480).await;
        let (action_id, successor) = offered(&offer);
        let commit = exchange(
            &answer,
            sequence + 1,
            480,
            true,
            Some(ack(&action_id, "committed")),
        );
        let (status, body) = control(&h, predecessor, &commit).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        gone(&h, predecessor, predecessor_incarnation).await;

        // The client changed its selection again during the handoff: the
        // first exchange on the committed successor already asks for 360.
        // The successor delivers the ask it was staged for (480), so this is
        // a change, and it stages a successor of its own.
        let own = start_answer(&h, successor);
        let (next, _) = ask_until_settled(&h, &own, successor, 1, 360).await;
        let (_, third) = offered(&next);
        assert_ne!(third, successor);
        assert_ne!(third, predecessor);
        // Back to the ask it delivers: that offer is withdrawn and nothing
        // stages, since the successor already plays it.
        let (status, body) = control(&h, successor, &exchange(&own, 200, 480, true, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_of(&body)["delivery"]["preparation"], json!("none"));
    }

    #[tokio::test]
    async fn a_successor_withdrawn_before_its_start_never_reaches_plex() {
        let h = harness().await;
        let (answer, predecessor) = playing(&h, "tv-withdrawn").await;
        let decisions = h.pms.asked(DECISION).len();
        let starts = h.pms.asked(START).len();

        // The successor's Start waits on Plex's item read; a newer ask
        // withdraws it meanwhile.
        let hold = Arc::clone(&h.pms.metadata_gate);
        let held = hold.lock().await;
        let (status, body) = control(&h, predecessor, &exchange(&answer, 2, 480, true, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_of(&body)["delivery"]["preparation"], json!("staging"));
        let (status, body) = control(&h, predecessor, &exchange(&answer, 3, 360, true, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_of(&body)["delivery"]["preparation"], json!("none"));
        drop(held);

        // The newer ask stages only once the withdrawn one has settled; by
        // then Plex was asked for one decision and one start, the newer
        // successor's, and none for the withdrawn one.
        let began = Instant::now();
        let mut sequence = 4;
        let offer = loop {
            let (status, body) = control(
                &h,
                predecessor,
                &exchange(&answer, sequence, 360, true, None),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let body = json_of(&body);
            if body["delivery"]["preparation"] == json!("offered") {
                break body;
            }
            assert!(began.elapsed() < END_BOUND, "the newer ask never staged");
            sequence += 1;
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        offered(&offer);
        assert_eq!(h.pms.asked(DECISION).len(), decisions + 1);
        assert_eq!(h.pms.asked(START).len(), starts + 1);
        assert_eq!(h.unsettled().await, 2);
    }

    #[tokio::test]
    async fn abort_the_deadline_and_a_newer_ask_each_withdraw_the_successor() {
        let h = harness().await;
        let (answer, predecessor) = playing(&h, "tv-withdraw").await;

        // Abort: stopped in Plex and settled; the predecessor plays on.
        let (offer, sequence) = ask_until_settled(&h, &answer, predecessor, 2, 480).await;
        let (action_id, successor) = offered(&offer);
        let successor_incarnation = incarnation(&h, successor);
        let abort = exchange(
            &answer,
            sequence + 1,
            480,
            true,
            Some(ack(&action_id, "aborted")),
        );
        let (status, body) = control(&h, predecessor, &abort).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        gone(&h, successor, successor_incarnation).await;
        assert!(stopped(&h, successor_incarnation));
        assert_eq!(h.unsettled().await, 1);
        // The exact abort replays; the slot is gone, so a repeat is stale.
        let (status, replay) = control(&h, predecessor, &abort).await;
        assert_eq!((status, replay), (StatusCode::OK, body));

        // A newer ask: the staged successor for 480 is withdrawn, and 360 is
        // staged once it has settled.
        let (offer, sequence) =
            ask_until_settled(&h, &answer, predecessor, sequence + 2, 480).await;
        let (_, at_480) = offered(&offer);
        let at_480_incarnation = incarnation(&h, at_480);
        let (newer, sequence) =
            ask_until_settled(&h, &answer, predecessor, sequence + 1, 360).await;
        gone(&h, at_480, at_480_incarnation).await;
        assert!(stopped(&h, at_480_incarnation));
        let newer = if newer["delivery"]["preparation"] == json!("none") {
            // Asked while the withdrawn one was still settling.
            ask_until_settled(&h, &answer, predecessor, sequence + 1, 360)
                .await
                .0
        } else {
            newer
        };
        let (_, at_360) = offered(&newer);
        assert_ne!(at_360, at_480);

        // The deadline: an uncommitted successor withdraws itself.
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(at_360)
            .expect("successor");
        let at_360_incarnation = held.incarnation;
        let now = Instant::now();
        assert!(!held.prepared_expired(now));
        assert!(held.prepared_expired(now + super::super::successor::SUCCESSOR_DEADLINE));
        assert_eq!(
            held.tick(h.state(), now + super::super::successor::SUCCESSOR_DEADLINE)
                .await,
            Err("replaced")
        );
        drop(held);
        gone(&h, at_360, at_360_incarnation).await;
        assert!(stopped(&h, at_360_incarnation));
        // The predecessor was never touched by any of it.
        assert!(h
            .state()
            .sharing
            .plex_sessions
            .get(predecessor)
            .is_some_and(|p| p.serving(clock_ms())));
        assert_eq!(h.unsettled().await, 1);
    }

    #[tokio::test]
    async fn a_successor_is_the_only_third_transcode_and_two_switches_cannot_make_four() {
        let h = harness().await;
        let (a, a_session) = playing(&h, "tv-a").await;
        let (b, b_session) = playing(&h, "tv-b").await;
        // A fresh third Start is refused: the flat budget is 2.
        let (status, _, code) = h.start(VIEWER, &start_request("tv-c")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{code:?}");
        // Player A switches: its successor is the third transcode.
        let (offer, _) = ask_until_settled(&h, &a, a_session, 2, 480).await;
        offered(&offer);
        assert_eq!(h.unsettled().await, 3);
        // Player B switching at the same time is declined: never a fourth.
        let (declined, _) = ask_until_settled(&h, &b, b_session, 2, 480).await;
        assert_eq!(declined["delivery"]["preparation"], json!("none"));
        assert_eq!(declined["action"]["type"], json!("none"));
        assert_eq!(h.unsettled().await, 3);
        // The refused ask is not retried with other parameters.
        let decisions = h.pms.asked("/video/:/transcode/universal/decision").len();
        let (again, _) = ask_until_settled(&h, &b, b_session, 20, 480).await;
        assert_eq!(again["delivery"]["preparation"], json!("none"));
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/decision").len(),
            decisions
        );
    }

    #[tokio::test]
    async fn unknown_actions_and_clients_without_a_second_player_get_no_successor() {
        let h = harness().await;
        let (answer, session) = playing(&h, "tv-single").await;
        // An action id this session never offered is stale.
        let stale = exchange(
            &answer,
            2,
            720,
            true,
            Some(ack(&Uuid::new_v4().to_string(), "committed")),
        );
        let (status, body) = control(&h, session, &stale).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let error: crate::playback_control::ControlErrorBody =
            serde_json::from_slice(&body).expect("control error");
        assert_eq!(error.code, "stale_control");
        assert!(error.is_valid_for_status(409));

        // A client that cannot hold a second player is declined: it reopens.
        let decisions = h.pms.asked("/video/:/transcode/universal/decision").len();
        let (status, body) = control(&h, session, &exchange(&answer, 3, 480, false, None)).await;
        assert_eq!(status, StatusCode::OK);
        let body = json_of(&body);
        assert_eq!(body["delivery"]["preparation"], json!("none"));
        assert_eq!(body["action"]["type"], json!("none"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            h.pms.asked("/video/:/transcode/universal/decision").len(),
            decisions
        );
        assert_eq!(h.unsettled().await, 1);
    }

    /// A successor exchange that reached a non-owner node crosses the
    /// T3b-2b hop unchanged; the owner stages and offers it, and the edge
    /// may relay the offer.
    #[tokio::test]
    async fn a_forwarded_exchange_stages_and_offers_a_successor_over_the_hop() {
        use crate::http::shared_receiver_playback::forwarding::{
            answer_plex, plex_control_round_trip, PlexForwardEnvelope, PlexForwardOperation,
        };
        let h = harness().await;
        let (answer, session) = playing(&h, "tv-hop-switch").await;
        let route = crate::media_sessions::read_media_session_route(
            &*h.state().store,
            crate::media_sessions::RouteReadSite::Verdict,
            &session.to_string(),
        )
        .await
        .expect("route read")
        .expect("route");
        let relayed = |sequence: u64| {
            let route = route.clone();
            let canonical_body = exchange(&answer, sequence, 480, true, None).to_string();
            let state = h.state().clone();
            async move {
                let wire = PlexForwardEnvelope::to_owner(
                    &route,
                    VIEWER.parse().expect("viewer"),
                    PlexForwardOperation::Control {
                        canonical_body: canonical_body.clone(),
                    },
                    Instant::now() + Duration::from_secs(5),
                )
                .expect("hop");
                let owner = answer_plex(&state, wire, Instant::now() + Duration::from_secs(5))
                    .await
                    .expect("owner answer");
                let relayed = plex_control_round_trip(owner, &route, &canonical_body)
                    .await
                    .expect("a relayable answer");
                assert_eq!(relayed.status(), StatusCode::OK);
                let bytes = axum::body::to_bytes(relayed.into_body(), usize::MAX)
                    .await
                    .expect("body");
                json_of(&bytes)
            }
        };
        let mut sequence = 2;
        // As in `ask_until_settled`: re-ask while staging, bounded in time.
        let deadline = tokio::time::Instant::now() + END_BOUND;
        let offer = loop {
            let body = relayed(sequence).await;
            if body["delivery"]["preparation"] != json!("staging") {
                break body;
            }
            sequence += 1;
            assert!(
                tokio::time::Instant::now() < deadline,
                "the successor never left staging"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let (_, successor) = offered(&offer);
        // Staged on the owner, for the viewer the edge computed.
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(successor)
            .expect("successor");
        assert!(held.awaiting_commit());
        assert_eq!(
            held.viewer.forwarded().map(|ip| ip.to_string()).as_deref(),
            Some(VIEWER)
        );
    }
}

/// Progress beats and the timeline position (playback §6 "T4a"), through the
/// public router against the fake Plex server.
mod progress {
    use std::time::Instant;

    use super::*;
    use crate::playback_control::PROTOCOL_V1;

    const CLIENT: &str = "0b7e5c1a-2f3d-4e5f-8a6b-7c8d9e0f1a2b";

    /// A started session: its Start answer and bearer session id.
    async fn started(h: &Harness, player: &str) -> (Value, Uuid) {
        let (status, answer, code) = h.start(VIEWER, &start_request(player)).await;
        assert_eq!(status, StatusCode::OK, "{code:?} {answer}");
        let session = session_of(&answer);
        (answer, session)
    }

    fn progress_uri(h: &Harness, item: &str) -> String {
        format!("/api/v1/shared/imports/{}/items/{item}/progress", h.import)
    }

    /// One beat through the public route: status, body and error code.
    async fn beat(
        h: &Harness,
        item: &str,
        session: Uuid,
        sequence: i64,
        position_ms: i64,
    ) -> (StatusCode, Value, Option<&'static str>) {
        let body = json!({"session_id": session, "sequence": sequence,
                          "position_ms": position_ms, "duration_ms": 120_000, "watched": false});
        let (status, _, bytes, code) = h
            .call(
                Method::POST,
                &progress_uri(h, item),
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                Some(&body),
            )
            .await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            code,
        )
    }

    /// One control exchange where the client is at `position_ms`, playing at
    /// `rate` under `demand`.
    async fn control(
        h: &Harness,
        answer: &Value,
        sequence: u64,
        position_ms: i64,
        rate: f64,
        demand: &str,
    ) -> StatusCode {
        let body = json!({
            "protocol": PROTOCOL_V1,
            "generation": answer["control"]["generation"],
            "control_epoch": answer["control"]["control_epoch"],
            "client_instance_id": CLIENT,
            "sequence": sequence, "demand": demand,
            "position_ms": position_ms, "buffered_from_ms": position_ms,
            "buffered_through_ms": position_ms + 4000,
            "playback_rate": rate, "render_state": "rendering", "seek_target_ms": null,
            "observed_download_bps": null,
            "selection": {"quality": {"mode": "manual", "height": 720}, "audio_track": 1,
                          "subtitle": {"mode": "off", "track": null}, "audio_offset_ms": 0,
                          "codec": "auto", "dynamic_range": "auto"},
            "capabilities": {"platform": "web", "max_height": 2160, "codecs": ["h264"],
                             "dynamic_ranges": ["sdr"], "dual_player_preparation": false},
            "observation": null, "acknowledgement": null,
            "supported_actions": [], "intent": null
        });
        let session = session_of(answer);
        let (status, _, bytes, _) = h
            .call(
                Method::POST,
                &format!("/api/v1/hls/{session}/control"),
                VIEWER,
                &[(header::CONTENT_TYPE.as_str(), "application/json")],
                Some(&body),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        status
    }

    /// The timeline reports Plex saw from the `from`th on: state and time.
    fn timelines_since(h: &Harness, from: usize) -> Vec<(String, i64)> {
        h.pms.asked("/:/timeline")[from..]
            .iter()
            .map(|uri| {
                let query: HashMap<&str, &str> = uri
                    .split_once('?')
                    .map_or("", |(_, q)| q)
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .collect();
                (
                    query
                        .get("state")
                        .map(|s| (*s).to_owned())
                        .unwrap_or_default(),
                    query.get("time").and_then(|t| t.parse().ok()).unwrap_or(-1),
                )
            })
            .collect()
    }

    /// One timeline report as of `now`: what Plex was told, if anything.
    async fn reported(h: &Harness, session: Uuid, now: Instant) -> Option<(String, i64)> {
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(session)
            .expect("registered");
        let from = h.pms.asked("/:/timeline").len();
        held.report_at(now).await.expect("timeline");
        let mut sent = timelines_since(h, from);
        assert!(sent.len() <= 1, "{sent:?}");
        sent.pop()
    }

    /// One timeline report as of `now`: what Plex was told.
    async fn report(h: &Harness, session: Uuid, now: Instant) -> (String, i64) {
        reported(h, session, now).await.expect("a timeline report")
    }

    /// Fetch segment `n` of a session through the public router.
    async fn fetch(h: &Harness, session: Uuid, n: u32) {
        let (status, _, _, _) = h
            .call(
                Method::GET,
                &format!("/api/v1/hls/{session}/seg{n}.ts"),
                VIEWER,
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }

    /// The timelines Plex saw for one Plex session (incarnation).
    fn timelines_of(h: &Harness, incarnation: Uuid) -> Vec<String> {
        h.pms
            .asked("/:/timeline")
            .into_iter()
            .filter(|uri| uri.contains(&incarnation.to_string()))
            .collect()
    }

    async fn status_of(h: &Harness, session: Uuid) -> Value {
        let (status, _, body, _) = h
            .call(
                Method::GET,
                &format!("/api/v1/hls/{session}/status"),
                VIEWER,
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).expect("status")
    }

    #[tokio::test]
    async fn a_beat_on_a_live_plex_session_is_history_and_the_next_timeline_carries_it() {
        let h = harness().await;
        let (_, session) = started(&h, "tv-progress").await;
        // Nothing fetched and nothing reported: Plex is told no position.
        assert_eq!(reported(&h, session, Instant::now()).await, None);

        let (status, body, code) = beat(&h, "1", session, 1, 12_000).await;
        assert_eq!(status, StatusCode::OK, "{code:?} {body}");
        assert_eq!(body, json!({"sequence": 1}));
        let user = h
            .state()
            .sharing
            .plex_sessions
            .get(session)
            .expect("registered")
            .user_id();
        let watch = h
            .state()
            .store
            .remote_watch(
                h.import,
                SourceId::parse("1").expect("library"),
                SourceId::parse("1").expect("item"),
                user,
            )
            .await
            .expect("history")
            .expect("written");
        assert_eq!((watch.sequence, watch.position_ms), (1, 12_000));
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("playing".into(), 12_000)
        );
        // The status reports where the viewer is; what it fetched stays the
        // segment estimate.
        let status = status_of(&h, session).await;
        assert_eq!(status["status"]["reported_position_ms"], json!(12_000));
        assert_eq!(status["status"]["fetched_end_ms"], json!(0));

        // Cinema's ordering: replay, stale and conflict.
        let (status, _, _) = beat(&h, "1", session, 1, 12_000).await;
        assert_eq!(status, StatusCode::OK);
        let (status, body, _) = beat(&h, "1", session, 0, 11_000).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({"code": "sharing_progress_stale", "current_sequence": 1})
        );
        let (status, body, _) = beat(&h, "1", session, 1, 13_000).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({"code": "sharing_progress_conflict", "current_sequence": 1})
        );
        // Neither moved the reported position.
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("playing".into(), 12_000)
        );

        // A beat naming another session, or another item, is not bound.
        let (status, _, code) = beat(&h, "1", Uuid::new_v4(), 2, 14_000).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code, Some("sharing_progress_session_binding_unavailable"));
        let (status, _, code) = beat(&h, "2", session, 2, 14_000).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code, Some("sharing_progress_session_binding_unavailable"));
        assert_eq!(
            h.state()
                .store
                .remote_watch(
                    h.import,
                    SourceId::parse("1").expect("library"),
                    SourceId::parse("1").expect("item"),
                    user,
                )
                .await
                .expect("history")
                .map(|w| w.sequence),
            Some(1)
        );

        // End: the stopped timeline leaves Plex at the last reported
        // position.
        let (status, _, _) = beat(&h, "1", session, 2, 42_000).await;
        assert_eq!(status, StatusCode::OK);
        let from = h.pms.asked("/:/timeline").len();
        let base = format!("/api/v1/hls/{session}");
        assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
        h.settled().await;
        assert!(
            timelines_since(&h, from).contains(&("stopped".into(), 42_000)),
            "{:?}",
            timelines_since(&h, from)
        );
        // An ended session binds no beat.
        let (status, _, code) = beat(&h, "1", session, 3, 43_000).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code, Some("sharing_progress_session_binding_unavailable"));
    }

    #[tokio::test]
    async fn a_paused_or_silent_viewer_is_reported_paused_where_it_is() {
        let h = harness().await;
        let (answer, session) = started(&h, "tv-paused").await;
        let now = Instant::now();
        // Rate 0 (valid only under `hold`): paused at the control position.
        control(&h, &answer, 1, 5_000, 0.0, "hold").await;
        assert_eq!(report(&h, session, now).await, ("paused".into(), 5_000));
        // Playing again.
        control(&h, &answer, 2, 6_000, 1.0, "active").await;
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("playing".into(), 6_000)
        );
        // A hold demand at a nonzero rate is paused too.
        control(&h, &answer, 3, 7_000, 1.0, "hold").await;
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("paused".into(), 7_000)
        );
        // A beat moves the position and keeps the last rate.
        control(&h, &answer, 4, 8_000, 1.0, "active").await;
        let (status, _, _) = beat(&h, "1", session, 1, 9_000).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("playing".into(), 9_000)
        );
        // A viewer silent for longer than the stale bound is paused there.
        let later = Instant::now() + REPORT_STALE + Duration::from_secs(1);
        assert_eq!(report(&h, session, later).await, ("paused".into(), 9_000));
        let base = format!("/api/v1/hls/{session}");
        assert_eq!(h.release(&base).await, StatusCode::NO_CONTENT);
        h.settled().await;
    }

    #[tokio::test]
    async fn a_beat_at_a_node_that_does_not_own_the_plex_session_answers_503() {
        let h = harness().await;
        let (_, session) = started(&h, "tv-elsewhere").await;
        let route = super::forwarding::route(&h, session).await;
        super::forwarding::owned_elsewhere(&h, session, &route).await;
        let (status, _, code) = beat(&h, "1", session, 1, 1_000).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code, Some("sharing_progress_session_binding_unavailable"));
        let user = h
            .state()
            .store
            .get_user_by_username("plex-playback-viewer")
            .await;
        let user = user.expect("user").expect("present").id;
        assert!(h
            .state()
            .store
            .remote_watch(
                h.import,
                SourceId::parse("1").expect("library"),
                SourceId::parse("1").expect("item"),
                user,
            )
            .await
            .expect("history")
            .is_none());
    }

    #[tokio::test]
    async fn a_resume_reports_the_first_fetched_segment_never_the_highest() {
        let h = harness().await;
        // A session ended before any fetch: Plex is stopped, and told no
        // position (never a paused 0, which could reset its viewOffset).
        let (_, idle) = started(&h, "tv-unfetched").await;
        let idle_incarnation = super::successors::incarnation(&h, idle);
        assert_eq!(
            h.release(&format!("/api/v1/hls/{idle}")).await,
            StatusCode::NO_CONTENT
        );
        h.settled().await;
        assert!(super::successors::stopped(&h, idle_incarnation));
        assert!(
            timelines_of(&h, idle_incarnation).is_empty(),
            "{:?}",
            timelines_of(&h, idle_incarnation)
        );

        // A resume near the end fetches from segment 40 on; the client
        // reports nothing yet (Apple's first beat comes about 10 s in).
        let (_, session) = started(&h, "tv-resume").await;
        let held = h
            .state()
            .sharing
            .plex_sessions
            .get(session)
            .expect("registered");
        let start = held
            .hls()
            .expect("served")
            .index
            .segment_start_ms(40)
            .expect("segment 40");
        assert_eq!(start, 320_000);
        for n in [40, 41, 42, 43] {
            fetch(&h, session, n).await;
        }
        assert_eq!(
            report(&h, session, Instant::now()).await,
            ("playing".into(), start)
        );
        let status = status_of(&h, session).await;
        assert_eq!(status["status"]["reported_position_ms"], json!(start));
        // Staleness counts from the seed: a client that never reports is
        // paused there, not playing until its idle end.
        let later = Instant::now() + REPORT_STALE + Duration::from_secs(1);
        assert_eq!(report(&h, session, later).await, ("paused".into(), start));
        // End's stopped timeline is at the seed too.
        let incarnation = super::successors::incarnation(&h, session);
        assert_eq!(
            h.release(&format!("/api/v1/hls/{session}")).await,
            StatusCode::NO_CONTENT
        );
        h.settled().await;
        let stopped: Vec<_> = timelines_of(&h, incarnation)
            .into_iter()
            .filter(|t| t.contains("state=stopped"))
            .collect();
        assert_eq!(stopped.len(), 1, "{stopped:?}");
        assert!(
            stopped[0].contains(&format!("time={start}&")),
            "{stopped:?}"
        );
    }

    /// Successors and the viewer's position (§5.2 with §6).
    mod successors {
        use super::super::successors::{
            ack, control, exchange, incarnation, offered, playing, stopped,
        };
        use super::*;

        /// `exchange` with the client at `position_ms`.
        fn at(mut body: Value, position_ms: i64) -> Value {
            body["position_ms"] = json!(position_ms);
            body["buffered_from_ms"] = json!(position_ms);
            body["buffered_through_ms"] = json!(position_ms + 4000);
            if let Some(ack) = body["acknowledgement"].as_object_mut() {
                ack.insert("buffered_through_ms".into(), json!(position_ms + 4000));
            }
            body
        }

        /// A started session with a staged and offered successor: the Start
        /// answer, predecessor, successor, action id and next sequence. Every
        /// exchange reports the client at `position_ms`.
        async fn offered_successor(
            h: &Harness,
            player: &str,
            position_ms: i64,
        ) -> (Value, Uuid, Uuid, String, u64) {
            let (answer, predecessor) = playing(h, player).await;
            for sequence in 2..202 {
                let (status, body) = control(
                    h,
                    predecessor,
                    &at(exchange(&answer, sequence, 480, true, None), position_ms),
                )
                .await;
                assert_eq!(status, StatusCode::OK);
                let body: Value = serde_json::from_slice(&body).expect("answer");
                if body["delivery"]["preparation"] != json!("staging") {
                    let (action_id, successor) = offered(&body);
                    return (answer, predecessor, successor, action_id, sequence + 1);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("the successor never left staging");
        }

        #[tokio::test]
        async fn a_beat_on_an_uncommitted_successor_is_refused() {
            let h = harness().await;
            let (_, predecessor, successor, _, _) =
                offered_successor(&h, "tv-beat-successor", 12_000).await;
            let held = h
                .state()
                .sharing
                .plex_sessions
                .get(successor)
                .expect("successor");
            assert!(held.awaiting_commit());
            let (status, _, code) = beat(&h, "1", successor, 1, 12_000).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(code, Some("sharing_progress_session_binding_unavailable"));
            // The predecessor, which the viewer still watches, binds it.
            let (status, _, code) = beat(&h, "1", predecessor, 1, 12_000).await;
            assert_eq!(status, StatusCode::OK, "{code:?}");
        }

        #[tokio::test]
        async fn a_committed_successor_starts_from_the_predecessors_last_report() {
            let h = harness().await;
            let (answer, predecessor, successor, action_id, sequence) =
                offered_successor(&h, "tv-seeded", 30_000).await;
            // The successor's own first fetch seeds it, but a seed never
            // outranks what the viewer reported.
            fetch(&h, successor, 0).await;
            let held = h
                .state()
                .sharing
                .plex_sessions
                .get(successor)
                .expect("successor");
            assert!(
                held.live
                    .lock()
                    .expect("live")
                    .reported
                    .expect("seed")
                    .seeded
            );
            let commit = at(
                exchange(
                    &answer,
                    sequence,
                    480,
                    true,
                    Some(ack(&action_id, "committed")),
                ),
                31_000,
            );
            let (status, body) = control(&h, predecessor, &commit).await;
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            assert!(!held.awaiting_commit());
            // The commit exchange is the predecessor's last report: the
            // successor carries it, its age included.
            let seeded = held.live.lock().expect("live").reported.expect("seeded");
            assert_eq!((seeded.position_ms, seeded.seeded), (31_000, false));
            if let Some(last) = h
                .state()
                .sharing
                .plex_sessions
                .get(predecessor)
                .and_then(|p| p.live.lock().expect("live").reported)
            {
                assert_eq!(seeded.at, last.at, "the report's age carries over");
            }
            assert_eq!(
                report(&h, successor, Instant::now()).await,
                ("playing".into(), 31_000)
            );
            assert_eq!(
                report(
                    &h,
                    successor,
                    seeded.at + REPORT_STALE + Duration::from_secs(1)
                )
                .await,
                ("paused".into(), 31_000)
            );
        }

        #[tokio::test]
        async fn a_withdrawn_successor_whose_predecessor_is_gone_sends_no_timeline() {
            let h = harness().await;
            let (_, _, successor, _, _) = offered_successor(&h, "tv-orphan", 20_000).await;
            let held = h
                .state()
                .sharing
                .plex_sessions
                .get(successor)
                .expect("successor");
            let successor_incarnation = incarnation(&h, successor);
            assert!(held.awaiting_commit());
            // While the predecessor is held, Plex hears the successor paused
            // where the predecessor is.
            assert_eq!(
                report(&h, successor, Instant::now()).await,
                ("paused".into(), 20_000)
            );
            // The brief window in which the predecessor is already gone: the
            // successor reports nothing (never a paused 0).
            held.live
                .lock()
                .expect("live")
                .prepared
                .as_mut()
                .expect("prepared")
                .predecessor = std::sync::Weak::new();
            let before = timelines_of(&h, successor_incarnation).len();
            assert_eq!(reported(&h, successor, Instant::now()).await, None);
            // Withdrawn: Plex is stopped, and told no stopped timeline.
            held.request_end("replaced");
            assert!(held.settled_within(END_BOUND).await);
            assert!(stopped(&h, successor_incarnation));
            assert_eq!(
                timelines_of(&h, successor_incarnation).len(),
                before,
                "{:?}",
                timelines_of(&h, successor_incarnation)
            );
        }
    }
}

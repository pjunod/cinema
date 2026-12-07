//! Request counters for the Plex source connector: every request this crate
//! sends goes through [`send`], so the counts are taken at that one choke
//! point rather than at each call site.
//!
//! Labels are closed sets: the endpoint is classified from the request's
//! path (never the host, a key or a token), and the outcome is the HTTP
//! answer's class. The counters are process-wide, so they are node-local;
//! `plurxd` renders them as `plurx_plex_source_requests_total`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What a request asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    TvPins,
    TvUser,
    TvResources,
    TvSignout,
    PmsIdentity,
    PmsSections,
    PmsSectionItems,
    PmsMetadata,
    PmsChildren,
    PmsArt,
    PmsDecision,
    PmsMaster,
    PmsIndex,
    PmsSegment,
    PmsPart,
    PmsStop,
    PmsTimeline,
    PmsStatusSessions,
    PmsTranscodeSessions,
    PmsScrobble,
    PmsUnscrobble,
    /// A path this list does not name: counted, never labelled by itself.
    Other,
}

impl Endpoint {
    pub const ALL: [Endpoint; 22] = [
        Endpoint::TvPins,
        Endpoint::TvUser,
        Endpoint::TvResources,
        Endpoint::TvSignout,
        Endpoint::PmsIdentity,
        Endpoint::PmsSections,
        Endpoint::PmsSectionItems,
        Endpoint::PmsMetadata,
        Endpoint::PmsChildren,
        Endpoint::PmsArt,
        Endpoint::PmsDecision,
        Endpoint::PmsMaster,
        Endpoint::PmsIndex,
        Endpoint::PmsSegment,
        Endpoint::PmsPart,
        Endpoint::PmsStop,
        Endpoint::PmsTimeline,
        Endpoint::PmsStatusSessions,
        Endpoint::PmsTranscodeSessions,
        Endpoint::PmsScrobble,
        Endpoint::PmsUnscrobble,
        Endpoint::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Endpoint::TvPins => "tv_pins",
            Endpoint::TvUser => "tv_user",
            Endpoint::TvResources => "tv_resources",
            Endpoint::TvSignout => "tv_signout",
            Endpoint::PmsIdentity => "pms_identity",
            Endpoint::PmsSections => "pms_sections",
            Endpoint::PmsSectionItems => "pms_section_items",
            Endpoint::PmsMetadata => "pms_metadata",
            Endpoint::PmsChildren => "pms_children",
            Endpoint::PmsArt => "pms_art",
            Endpoint::PmsDecision => "pms_decision",
            Endpoint::PmsMaster => "pms_master",
            Endpoint::PmsIndex => "pms_index",
            Endpoint::PmsSegment => "pms_segment",
            Endpoint::PmsPart => "pms_part",
            Endpoint::PmsStop => "pms_stop",
            Endpoint::PmsTimeline => "pms_timeline",
            Endpoint::PmsStatusSessions => "pms_status_sessions",
            Endpoint::PmsTranscodeSessions => "pms_transcode_sessions",
            Endpoint::PmsScrobble => "pms_scrobble",
            Endpoint::PmsUnscrobble => "pms_unscrobble",
            Endpoint::Other => "other",
        }
    }

    /// The endpoint a request path names, as this crate writes its paths.
    pub fn of_path(path: &str) -> Endpoint {
        const UNIVERSAL: &str = "/video/:/transcode/universal/";
        if let Some(rest) = path.strip_prefix("/api/v2/") {
            return match rest {
                "user" => Endpoint::TvUser,
                "resources" => Endpoint::TvResources,
                "users/signout" => Endpoint::TvSignout,
                r if r == "pins" || r.starts_with("pins/") => Endpoint::TvPins,
                _ => Endpoint::Other,
            };
        }
        if let Some(rest) = path.strip_prefix(UNIVERSAL) {
            return match rest {
                "decision" => Endpoint::PmsDecision,
                "start.m3u8" => Endpoint::PmsMaster,
                "stop" => Endpoint::PmsStop,
                r if r.starts_with("session/") && r.ends_with("/index.m3u8") => Endpoint::PmsIndex,
                r if r.starts_with("session/") && r.ends_with(".ts") => Endpoint::PmsSegment,
                _ => Endpoint::Other,
            };
        }
        if let Some(rest) = path.strip_prefix("/library/sections") {
            return match rest {
                "" => Endpoint::PmsSections,
                r if r.ends_with("/all") => Endpoint::PmsSectionItems,
                _ => Endpoint::Other,
            };
        }
        if let Some(rest) = path.strip_prefix("/library/metadata/") {
            return if rest.ends_with("/children") {
                Endpoint::PmsChildren
            } else if rest.contains('/') {
                // `/library/metadata/{key}/{kind}/{stamp}` is an image key,
                // read only through the photo transcoder.
                Endpoint::Other
            } else {
                Endpoint::PmsMetadata
            };
        }
        match path {
            "/identity" => Endpoint::PmsIdentity,
            "/photo/:/transcode" => Endpoint::PmsArt,
            "/:/timeline" => Endpoint::PmsTimeline,
            "/:/scrobble" => Endpoint::PmsScrobble,
            "/:/unscrobble" => Endpoint::PmsUnscrobble,
            "/status/sessions" => Endpoint::PmsStatusSessions,
            "/transcode/sessions" => Endpoint::PmsTranscodeSessions,
            p if p.starts_with("/library/parts/") => Endpoint::PmsPart,
            _ => Endpoint::Other,
        }
    }
}

/// How the exchange went at the HTTP level. A body that is later refused
/// (too large, not the expected shape) still counts as the answer it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 2xx.
    Ok,
    /// 401: the token was rejected.
    Unauthorized,
    /// 403: the token was accepted, the request refused.
    Forbidden,
    NotFound,
    /// 429 or 503.
    Busy,
    /// Any other status.
    Status,
    /// No answer: connection, TLS, or the deadline.
    Transport,
    /// The caller stopped waiting before an answer came (a seek or quality
    /// switch dropping a segment, a viewer leaving a browse): not a sign
    /// the server is unreachable.
    Cancelled,
}

impl Outcome {
    pub const ALL: [Outcome; 8] = [
        Outcome::Ok,
        Outcome::Unauthorized,
        Outcome::Forbidden,
        Outcome::NotFound,
        Outcome::Busy,
        Outcome::Status,
        Outcome::Transport,
        Outcome::Cancelled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Unauthorized => "unauthorized",
            Outcome::Forbidden => "forbidden",
            Outcome::NotFound => "not_found",
            Outcome::Busy => "busy",
            Outcome::Status => "status",
            Outcome::Transport => "transport",
            Outcome::Cancelled => "cancelled",
        }
    }

    fn of_status(status: u16) -> Outcome {
        match status {
            200..=299 => Outcome::Ok,
            401 => Outcome::Unauthorized,
            403 => Outcome::Forbidden,
            404 => Outcome::NotFound,
            429 | 503 => Outcome::Busy,
            _ => Outcome::Status,
        }
    }
}

const ENDPOINTS: usize = Endpoint::ALL.len();
const OUTCOMES: usize = Outcome::ALL.len();
#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);
static REQUESTS: [AtomicU64; ENDPOINTS * OUTCOMES] = [ZERO; ENDPOINTS * OUTCOMES];

fn index(endpoint: Endpoint, outcome: Outcome) -> usize {
    let e = Endpoint::ALL
        .iter()
        .position(|x| *x == endpoint)
        .unwrap_or(ENDPOINTS - 1);
    let o = Outcome::ALL
        .iter()
        .position(|x| *x == outcome)
        .unwrap_or(OUTCOMES - 1);
    e * OUTCOMES + o
}

pub fn record(endpoint: Endpoint, outcome: Outcome) {
    REQUESTS[index(endpoint, outcome)].fetch_add(1, Ordering::Relaxed);
}

/// Every (endpoint, outcome) count, each closed label pair exactly once.
pub fn requests() -> Vec<(&'static str, &'static str, u64)> {
    let mut out = Vec::with_capacity(ENDPOINTS * OUTCOMES);
    for endpoint in Endpoint::ALL {
        for outcome in Outcome::ALL {
            out.push((
                endpoint.label(),
                outcome.label(),
                REQUESTS[index(endpoint, outcome)].load(Ordering::Relaxed),
            ));
        }
    }
    out
}

/// Send `req` and count its answer. `first_byte` bounds the wait for the
/// answer's head. A request that gets no answer (connection, TLS, that
/// deadline) counts as `transport`; one whose caller stopped waiting and
/// dropped it counts as `cancelled`.
pub(crate) async fn send(
    req: reqwest::RequestBuilder,
    first_byte: Option<Duration>,
) -> Result<reqwest::Response, SendError> {
    let (client, request) = req.build_split();
    let request = request.map_err(|e| SendError::Transport(e.without_url().to_string()))?;
    let mut pending = Pending {
        endpoint: Endpoint::of_path(request.url().path()),
        answered: false,
    };
    let sent = client.execute(request);
    let answer = match first_byte {
        Some(limit) => match tokio::time::timeout(limit, sent).await {
            Ok(answer) => answer,
            Err(_) => {
                pending.settle(Outcome::Transport);
                return Err(SendError::Deadline);
            }
        },
        None => sent.await,
    };
    match answer {
        Ok(res) => {
            pending.settle(Outcome::of_status(res.status().as_u16()));
            Ok(res)
        }
        Err(e) => {
            pending.settle(Outcome::Transport);
            Err(SendError::Transport(e.without_url().to_string()))
        }
    }
}

/// A request not yet answered: counted as `cancelled` if its future is
/// dropped before [`send`] settles it.
struct Pending {
    endpoint: Endpoint,
    answered: bool,
}

impl Pending {
    fn settle(&mut self, outcome: Outcome) {
        self.answered = true;
        record(self.endpoint, outcome);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            record(self.endpoint, Outcome::Cancelled);
        }
    }
}

/// Why [`send`] got no answer. The text never carries the URL.
pub(crate) enum SendError {
    Transport(String),
    Deadline,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_path_this_crate_writes_has_its_own_endpoint() {
        for (path, endpoint) in [
            ("/api/v2/pins", Endpoint::TvPins),
            ("/api/v2/pins/42", Endpoint::TvPins),
            ("/api/v2/user", Endpoint::TvUser),
            ("/api/v2/resources", Endpoint::TvResources),
            ("/api/v2/users/signout", Endpoint::TvSignout),
            ("/identity", Endpoint::PmsIdentity),
            ("/library/sections", Endpoint::PmsSections),
            ("/library/sections/1/all", Endpoint::PmsSectionItems),
            ("/library/metadata/1", Endpoint::PmsMetadata),
            ("/library/metadata/1,2", Endpoint::PmsMetadata),
            ("/library/metadata/1/children", Endpoint::PmsChildren),
            ("/photo/:/transcode", Endpoint::PmsArt),
            (
                "/video/:/transcode/universal/decision",
                Endpoint::PmsDecision,
            ),
            (
                "/video/:/transcode/universal/start.m3u8",
                Endpoint::PmsMaster,
            ),
            (
                "/video/:/transcode/universal/session/abc/base/index.m3u8",
                Endpoint::PmsIndex,
            ),
            (
                "/video/:/transcode/universal/session/abc/base/00001.ts",
                Endpoint::PmsSegment,
            ),
            ("/library/parts/1/2/file.mkv", Endpoint::PmsPart),
            ("/video/:/transcode/universal/stop", Endpoint::PmsStop),
            ("/:/timeline", Endpoint::PmsTimeline),
            ("/status/sessions", Endpoint::PmsStatusSessions),
            ("/transcode/sessions", Endpoint::PmsTranscodeSessions),
            ("/:/scrobble", Endpoint::PmsScrobble),
            ("/:/unscrobble", Endpoint::PmsUnscrobble),
            ("/somewhere/else", Endpoint::Other),
        ] {
            assert_eq!(Endpoint::of_path(path), endpoint, "{path}");
        }
        // Every endpoint but `other` is named by some path above.
        assert_eq!(Endpoint::ALL.len(), 22);
    }

    #[test]
    fn the_snapshot_holds_each_closed_label_pair_once() {
        let before = requests();
        record(Endpoint::PmsDecision, Outcome::Busy);
        let after = requests();
        assert_eq!(after.len(), Endpoint::ALL.len() * Outcome::ALL.len());
        let mut pairs: Vec<_> = after.iter().map(|(e, o, _)| (*e, *o)).collect();
        pairs.sort();
        pairs.dedup();
        assert_eq!(pairs.len(), after.len());
        let count = |rows: &[(&str, &str, u64)]| {
            rows.iter()
                .find(|(e, o, _)| *e == "pms_decision" && *o == "busy")
                .map(|r| r.2)
                .expect("present")
        };
        assert!(count(&after) > count(&before));
        assert_eq!(Outcome::of_status(206), Outcome::Ok);
        assert_eq!(Outcome::of_status(416), Outcome::Status);
        assert_eq!(Outcome::of_status(503), Outcome::Busy);
    }

    fn count(endpoint: &str, outcome: &str) -> u64 {
        requests()
            .into_iter()
            .find(|(e, o, _)| *e == endpoint && *o == outcome)
            .map(|r| r.2)
            .expect("present")
    }

    /// A server that accepts the connection and never answers.
    async fn silent() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        (addr, held)
    }

    #[tokio::test]
    async fn no_answer_is_transport_and_a_dropped_request_is_cancelled() {
        let (addr, held) = silent().await;
        let client = reqwest::Client::new();
        let url = format!("http://{addr}/video/:/transcode/universal/session/m/base/00001.ts");

        // The deadline passes: the server is not answering.
        let transport = count("pms_segment", "transport");
        let cancelled = count("pms_segment", "cancelled");
        let deadline = send(client.get(&url), Some(Duration::from_millis(50))).await;
        assert!(matches!(deadline, Err(SendError::Deadline)));
        assert!(count("pms_segment", "transport") > transport);

        // The caller stops waiting (a seek drops the segment): cancelled.
        let transport = count("pms_segment", "transport");
        let dropped =
            tokio::time::timeout(Duration::from_millis(50), send(client.get(&url), None)).await;
        assert!(dropped.is_err());
        assert!(count("pms_segment", "cancelled") > cancelled);
        assert_eq!(count("pms_segment", "transport"), transport);

        // Nothing listening: the connection fails, transport.
        held.abort();
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind")
            .local_addr()
            .expect("addr");
        let refused = send(
            client.get(format!("http://{closed}/library/sections/9/all")),
            None,
        )
        .await;
        assert!(matches!(refused, Err(SendError::Transport(_))));
        assert!(count("pms_section_items", "transport") > 0);
    }
}

//! The one web address of a cluster (`cluster.public_url`), and the page load
//! that is sent to it.
//!
//! Only the web app's own document is ever redirected: `root_dispatch` and
//! `web::fallback` ask here just before they serve the shell. The API, media,
//! assets and the Plex and Jellyfin facades never reach this module, because
//! native clients and the other nodes use node addresses.

use axum::body::Body;
use axum::extract::State;
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use axum::Json;
use serde::Serialize;
use std::time::{Duration, Instant};

use plurx_core::cluster::membership_types::normalize_internal_http_base;
use plurx_core::store::{keys, stored_switch};

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

/// How long the advisory check waits for the address, over all its requests.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// More than any `GET /api/v1/server` answer.
const CHECK_MAX_BYTES: usize = 64 * 1024;
/// Enough for a proxy that moves http to https and adds a port.
const CHECK_MAX_HOPS: usize = 3;

/// The stored form of an address an admin typed: an http(s) origin with no
/// trailing slash, or empty to clear it.
pub(super) fn parse(value: &str) -> Result<String, ApiError> {
    if value.trim().is_empty() {
        return Ok(String::new());
    }
    normalize_internal_http_base(value).ok_or_else(|| {
        ApiError::BadRequest(
            "the public address must be an http or https address with no path, such as https://cinema.example"
                .into(),
        )
    })
}

/// The address a stored value names, if it names one.
pub(super) fn stored(value: Option<&str>) -> Option<String> {
    value.and_then(normalize_internal_http_base)
}

/// A browser navigation to the web app. Browsers name `text/html` in `Accept`
/// when they load a page; scripts, players and probes do not.
///
/// The native apps' book reader is a page load too, but its app signs it in
/// on the origin it asked for and refuses to leave it, so it stays.
fn is_page_load(method: &Method, uri: &Uri, headers: &HeaderMap) -> bool {
    method == Method::GET
        && headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.to_ascii_lowercase().contains("text/html"))
        && !plurx_compat_plex::looks_like_plex(headers)
        && !is_native_reader(uri)
}

/// Read as the web app reads it (`NATIVE_READER_BOOT` in core/app.js): the
/// first `native-reader` in the decoded query is `1`.
fn is_native_reader(uri: &Uri) -> bool {
    uri.query()
        .and_then(|query| {
            let mut url = reqwest::Url::parse("http://localhost").ok()?;
            url.set_query(Some(query));
            let value = url
                .query_pairs()
                .find(|(key, _)| key == "native-reader")?
                .1
                .into_owned();
            Some(value == "1")
        })
        .unwrap_or(false)
}

/// The host name a request was sent to, spelled as `Url` spells it. `None`
/// when the request names no host, several, or something that is not one.
fn request_host(uri: &Uri, headers: &HeaderMap) -> Option<String> {
    let authority = match uri.authority() {
        Some(authority) => authority.clone(),
        None => {
            let mut hosts = headers.get_all(header::HOST).iter();
            let host = hosts.next()?;
            if hosts.next().is_some() {
                return None;
            }
            host.to_str().ok()?.parse::<Authority>().ok()?
        }
    };
    if authority.as_str().contains('@') {
        return None;
    }
    host_of(&format!("http://{}", authority.host()))
}

fn host_of(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin).ok()?;
    Some(url.host_str()?.trim_end_matches('.').to_owned())
}

/// Where a request for the web app's document is sent instead, if anywhere.
///
/// Host names are compared without ports. A proxy that ends TLS or maps a
/// port may pass `Host` with the public port, its own, or none, and this node
/// cannot tell which; treating a different port on the public name as another
/// address would send that proxy's visitors round in a loop. So an address
/// that differs from the public one only by port or scheme is left alone.
fn redirect_target(
    public_url: Option<&str>,
    present_nodes: bool,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Option<String> {
    if present_nodes || !is_page_load(method, uri, headers) {
        return None;
    }
    let public_url = stored(public_url)?;
    if request_host(uri, headers)? == host_of(&public_url)? {
        return None;
    }
    let path = uri.path_and_query().map_or("/", |value| value.as_str());
    path.starts_with('/').then(|| format!("{public_url}{path}"))
}

/// The redirect a request for the web app's document gets, or `None` to serve
/// the document here. A read that fails serves it: the page is what an admin
/// needs when something is wrong.
pub(super) async fn page_redirect(
    state: &AppState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Option<Response> {
    if !is_page_load(method, uri, headers) {
        return None;
    }
    let (public_url, present_nodes) = match state
        .applied
        .setting_pair(keys::CLUSTER_PUBLIC_URL, keys::CLUSTER_PRESENT_NODES)
        .await
    {
        Ok(settings) => settings,
        Err(error) => {
            tracing::warn!(%error, "public address unread; serving the web app from this node");
            return None;
        }
    };
    let target = redirect_target(
        public_url.as_deref(),
        stored_switch(present_nodes.as_deref(), false),
        method,
        uri,
        headers,
    )?;
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, HeaderValue::from_str(&target).ok()?);
    // The setting can change at any time, so no browser may remember this.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Some(response)
}

/// What answered at the saved public address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CheckResult {
    /// This server, on whichever node.
    ThisServer,
    /// This server, but its page sends a browser back to the address it just
    /// asked: a proxy there does not pass the original `Host`.
    RedirectLoop,
    /// Something that is not this server.
    AnotherServer,
    /// Nothing this node could reach or trust.
    NoAnswer,
}

#[derive(Debug, Serialize)]
pub(super) struct PublicUrlCheck {
    /// The saved address; null when there is none.
    url: Option<String>,
    /// Null when there is no address to ask.
    answer: Option<CheckResult>,
}

/// GET /api/v1/settings/public-url — admin. Whether the saved public address
/// answers as this server. The web app asks after a save and shows the result
/// as advice; nothing reads it to accept or refuse a setting.
///
/// Asked from the node because a page at a node's address cannot read another
/// origin's answer. It takes no address, so it only ever asks the saved one.
pub(super) async fn check(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<PublicUrlCheck>, ApiError> {
    let url = stored(
        state
            .store
            .get_setting(keys::CLUSTER_PUBLIC_URL)
            .await?
            .as_deref(),
    );
    let answer = match &url {
        Some(url) => Some(ask(url, &state.store.instance_id().await?, CHECK_TIMEOUT).await),
        None => None,
    };
    Ok(Json(PublicUrlCheck { url, answer }))
}

async fn ask(url: &str, instance_id: &str, timeout: Duration) -> CheckResult {
    let asked = async {
        let deadline = Instant::now() + timeout;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        if answering_id(&client, url, deadline).await?.as_deref() != Some(instance_id) {
            return Ok(CheckResult::AnotherServer);
        }
        // The API is never redirected, so only the page shows whether a
        // browser stays at this address.
        let page = follow(&client, &format!("{url}/"), "text/html", deadline).await?;
        Ok::<_, reqwest::Error>(match page {
            Followed::Loop => CheckResult::RedirectLoop,
            Followed::Answer(_) | Followed::Left => CheckResult::ThisServer,
        })
    };
    asked.await.unwrap_or_else(|error| {
        tracing::debug!(%error, "the public address did not answer");
        CheckResult::NoAnswer
    })
}

/// Where following an address's redirects ended.
enum Followed {
    /// An answer that is not a redirect.
    Answer(reqwest::Response),
    /// A redirect back to the address that was asked.
    Loop,
    /// A redirect this check does not follow, or too many of them.
    Left,
}

/// GET an address, following only the hops `may_follow` allows.
async fn follow(
    client: &reqwest::Client,
    address: &str,
    accept: &'static str,
    deadline: Instant,
) -> Result<Followed, reqwest::Error> {
    let Ok(asked) = reqwest::Url::parse(address) else {
        return Ok(Followed::Left);
    };
    let mut url = asked.clone();
    for _ in 0..=CHECK_MAX_HOPS {
        let response = client
            .get(url.clone())
            .header(header::ACCEPT, accept)
            .timeout(deadline.saturating_duration_since(Instant::now()))
            .send()
            .await?;
        if !response.status().is_redirection() {
            return Ok(Followed::Answer(response));
        }
        let Some(next) = response
            .headers()
            .get(header::LOCATION)
            .and_then(|location| location.to_str().ok())
            .and_then(|location| url.join(location).ok())
        else {
            return Ok(Followed::Left);
        };
        if next == asked {
            return Ok(Followed::Loop);
        }
        if !may_follow(&url, &next) {
            return Ok(Followed::Left);
        }
        url = next;
    }
    Ok(Followed::Left)
}

/// Whether the check may take a redirect: to the same host name, and never
/// from https to http. Whatever answers at the address must not be able to
/// point this node at another machine, or at itself.
fn may_follow(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.host_str().is_some()
        && from.host_str() == to.host_str()
        && (to.scheme() == "https" || (to.scheme() == "http" && from.scheme() == "http"))
}

/// The `instance_id` the address reports, or `None` when what answered does
/// not report one.
async fn answering_id(
    client: &reqwest::Client,
    url: &str,
    deadline: Instant,
) -> Result<Option<String>, reqwest::Error> {
    let followed = follow(
        client,
        &format!("{url}/api/v1/server"),
        "application/json",
        deadline,
    )
    .await?;
    let Followed::Answer(mut response) = followed else {
        return Ok(None);
    };
    // A proxy with no node to ask answers for itself.
    if response.status().is_server_error() {
        response = response.error_for_status()?;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > CHECK_MAX_BYTES {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|info| Some(info.get("instance_id")?.as_str()?.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_an_origin_or_nothing() {
        for (typed, saved) in [
            ("", ""),
            ("  ", ""),
            ("https://cinema.example", "https://cinema.example"),
            (" HTTPS://Cinema.Example:443/ ", "https://cinema.example"),
            ("http://cinema.example:80", "http://cinema.example"),
            ("http://cinema.example:32400", "http://cinema.example:32400"),
            ("http://[2001:DB8::1]:32400/", "http://[2001:db8::1]:32400"),
        ] {
            assert_eq!(parse(typed).expect(typed), saved, "{typed:?}");
        }
        for typed in [
            "cinema.example",
            "//cinema.example",
            "/web",
            "ftp://cinema.example",
            "javascript:alert(1)",
            "https://",
            "https://cinema.example/web",
            "https://cinema.example/?a=1",
            "https://cinema.example?",
            "https://cinema.example/#/settings",
            "https://operator@cinema.example",
            "https://operator:secret@cinema.example",
            "https://cinema.example:99999",
        ] {
            assert!(
                matches!(parse(typed), Err(ApiError::BadRequest(_))),
                "{typed:?}"
            );
        }
    }

    #[test]
    fn only_a_page_load_on_another_host_is_sent_to_the_public_address() {
        const PUBLIC: Option<&str> = Some("https://cinema.example");
        const HTML: &str = "text/html,application/xhtml+xml,*/*;q=0.8";
        struct Case {
            why: &'static str,
            public: Option<&'static str>,
            present_nodes: bool,
            method: Method,
            uri: &'static str,
            headers: &'static [(&'static str, &'static str)],
            target: Option<&'static str>,
        }
        let case = |why, headers, target| Case {
            why,
            public: PUBLIC,
            present_nodes: false,
            method: Method::GET,
            uri: "/",
            headers,
            target,
        };
        let node: &[(&str, &str)] = &[("host", "10.42.0.3:32400"), ("accept", HTML)];
        let home = Some("https://cinema.example/");
        let cases = [
            case("a node address", node, home),
            Case {
                uri: "/watch/42?next=%2Fsettings&x=a%20b",
                ..case(
                    "path and query are kept",
                    node,
                    Some("https://cinema.example/watch/42?next=%2Fsettings&x=a%20b"),
                )
            },
            Case {
                uri: "//other.example/",
                ..case(
                    "a path cannot name another host",
                    node,
                    Some("https://cinema.example//other.example/"),
                )
            },
            Case {
                uri: "http://10.42.0.3:32400/web",
                ..case(
                    "HTTP/2 names the host in the target",
                    &[("accept", HTML)],
                    Some("https://cinema.example/web"),
                )
            },
            Case {
                public: Some("http://[2001:db8::1]:8080"),
                ..case("IPv6", node, Some("http://[2001:db8::1]:8080/"))
            },
            Case {
                present_nodes: true,
                ..case("nodes are shown", node, None)
            },
            Case {
                public: None,
                ..case("no public address", node, None)
            },
            Case {
                public: Some(""),
                ..case("a cleared public address", node, None)
            },
            Case {
                public: Some("cinema.example"),
                ..case("a stored value that is no address", node, None)
            },
            Case {
                method: Method::HEAD,
                ..case("HEAD", node, None)
            },
            Case {
                method: Method::POST,
                ..case("POST", node, None)
            },
            Case {
                uri: "/?native-reader=1",
                ..case("a native app's reader", node, None)
            },
            Case {
                uri: "/?a=b&native%2Dreader=1&native-reader=2",
                ..case("the reader anywhere in the query", node, None)
            },
            Case {
                uri: "/?native-reader=10",
                ..case(
                    "another value",
                    node,
                    Some("https://cinema.example/?native-reader=10"),
                )
            },
            Case {
                uri: "/?native-reader=0&native-reader=1",
                ..case(
                    "the web app reads the first one",
                    node,
                    Some("https://cinema.example/?native-reader=0&native-reader=1"),
                )
            },
            Case {
                uri: "/?x-native-reader=1",
                ..case(
                    "another key",
                    node,
                    Some("https://cinema.example/?x-native-reader=1"),
                )
            },
            case(
                "not a browser navigation",
                &[("host", "10.42.0.3:32400"), ("accept", "*/*")],
                None,
            ),
            case("no Accept", &[("host", "10.42.0.3:32400")], None),
            case(
                "a Plex client",
                &[
                    ("host", "10.42.0.3:32400"),
                    ("accept", HTML),
                    ("x-plex-product", "Plexamp"),
                ],
                None,
            ),
            case(
                "the public host",
                &[("host", "cinema.example"), ("accept", HTML)],
                None,
            ),
            case(
                "the public host, spelled differently",
                &[("host", "Cinema.Example."), ("accept", HTML)],
                None,
            ),
            case(
                "the public host behind a proxy that keeps its port",
                &[("host", "cinema.example:443"), ("accept", HTML)],
                None,
            ),
            case(
                "the public host on this node's own port",
                &[("host", "cinema.example:32400"), ("accept", HTML)],
                None,
            ),
            Case {
                public: Some("https://cinema.example:8443"),
                ..case(
                    "a proxy that drops the public port",
                    &[("host", "cinema.example"), ("accept", HTML)],
                    None,
                )
            },
            case(
                "a longer name is another host",
                &[("host", "cinema.example.test"), ("accept", HTML)],
                home,
            ),
            case("no host", &[("accept", HTML)], None),
            case("an empty host", &[("host", ""), ("accept", HTML)], None),
            case(
                "user information in the host",
                &[("host", "operator@10.42.0.3"), ("accept", HTML)],
                None,
            ),
            case(
                "two hosts",
                &[
                    ("host", "10.42.0.3"),
                    ("host", "10.42.0.4"),
                    ("accept", HTML),
                ],
                None,
            ),
        ];
        for case in cases {
            let mut headers = HeaderMap::new();
            for (name, value) in case.headers {
                headers.append(*name, HeaderValue::from_static(value));
            }
            assert_eq!(
                redirect_target(
                    case.public,
                    case.present_nodes,
                    &case.method,
                    &case.uri.parse().expect("URI"),
                    &headers,
                )
                .as_deref(),
                case.target,
                "{}",
                case.why
            );
        }
    }

    #[test]
    fn the_check_stays_on_the_host_it_was_given() {
        let url = |value: &str| reqwest::Url::parse(value).expect("URL");
        for (from, to, allowed) in [
            ("http://cinema.example/", "https://cinema.example/", true),
            (
                "http://cinema.example/",
                "https://cinema.example:8443/",
                true,
            ),
            (
                "https://cinema.example/",
                "https://cinema.example/web",
                true,
            ),
            ("http://cinema.example/", "http://cinema.example/web", true),
            ("https://cinema.example/", "http://cinema.example/", false),
            ("http://cinema.example/", "http://127.0.0.1/", false),
            ("http://cinema.example/", "http://169.254.0.1/", false),
            (
                "http://cinema.example/",
                "https://www.cinema.example/",
                false,
            ),
            ("http://cinema.example/", "file:///etc/hosts", false),
        ] {
            assert_eq!(may_follow(&url(from), &url(to)), allowed, "{from} -> {to}");
        }
    }

    /// Both bounds of the check, against an address that reports the right id.
    #[tokio::test]
    async fn the_check_is_bounded_in_size_and_time() {
        use std::future::IntoFuture;
        let listen = || async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("listener");
            let url = format!("http://{}", listener.local_addr().expect("address"));
            (listener, url)
        };
        let (exact, exact_url) = listen().await;
        let (large, large_url) = listen().await;
        // Accepted by the system, never answered.
        let (_silent, silent_url) = listen().await;
        let answer = |padding: usize| {
            let body = format!(
                r#"{{"instance_id":"this","padding":"{}"}}"#,
                "x".repeat(padding)
            );
            axum::Router::new().fallback(move || async move { body })
        };
        let long = Duration::from_secs(30);
        let checks = async {
            assert_eq!(ask(&exact_url, "this", long).await, CheckResult::ThisServer);
            assert_eq!(
                ask(&large_url, "this", long).await,
                CheckResult::AnotherServer
            );
            assert_eq!(
                ask(&silent_url, "this", Duration::from_millis(200)).await,
                CheckResult::NoAnswer
            );
        };
        tokio::select! {
            _ = axum::serve(exact, answer(0)).into_future() => panic!("the server stopped"),
            _ = axum::serve(large, answer(CHECK_MAX_BYTES)).into_future() => panic!("the server stopped"),
            () = checks => {}
        }
    }
}

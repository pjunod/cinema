//! Plex Media Server compatibility endpoints (Tier 1, docs/CLIENTS.md §3).
//!
//! A translation façade over plurx-core services for direct-connect clients
//! (Kodi Composite/PKC, python-plexapi, Home Assistant). Responses are XML
//! `MediaContainer` documents — the Plex default these clients use. Auth is by
//! `X-Plex-Token` (a plurx token); a request without a valid token is rejected
//! (401), the same bar as the native API. Server discovery (`identity`, root)
//! stays public. Never contacts plex.tv.

use axum::extract::{FromRequestParts, Path, Query, RawQuery, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use plurx_compat_plex as plex;
use plurx_compat_plex::map::{self, View};
use plurx_core::auth;
use plurx_core::domain::{Item, ItemKind, User};
use std::collections::HashMap;

use super::error::ApiError;
use crate::state::AppState;

/// The requesting Plex user, resolved from a valid `X-Plex-Token` (a plurx
/// token). A missing or unknown token is rejected (401) — the same bar as the
/// native API, so the Plex mirror can't be used to bypass auth.
pub struct PlexUser(pub User);

fn plex_token(parts: &Parts) -> Option<String> {
    if let Some(v) = parts.headers.get("x-plex-token") {
        if let Ok(s) = v.to_str() {
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
    }
    parts.uri.query().and_then(|q| {
        q.split('&').find_map(|kv| {
            let (k, val) = kv.split_once('=')?;
            (k == "X-Plex-Token" || k == "x-plex-token").then(|| val.to_owned())
        })
    })
}

impl FromRequestParts<AppState> for PlexUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        // Require a valid token — no anonymous fallback. Serving a tokenless
        // request as the admin turned the Plex mirror into an auth bypass:
        // `/library/parts/...` streamed any file and `/:/timeline` wrote watch
        // state, both unauthenticated. Discovery (`identity`, root) takes no
        // PlexUser, so clients still find the server before authenticating.
        let token = plex_token(parts).ok_or(ApiError::Unauthorized)?;
        // The Plex mirror carries its token in the query string as often as
        // in a header, and no Plex client holds a personal access token:
        // refuse one here rather than let it into URLs.
        if auth::is_personal_access_token(&token) {
            return Err(ApiError::Unauthorized);
        }
        let hash = auth::hash_token(&token);
        state
            .store
            .user_for_token(&hash)
            .await?
            .map(PlexUser)
            .ok_or(ApiError::Unauthorized)
    }
}

/// XML `MediaContainer` response with the Plex content type.
fn xml(el: plex::Element) -> Response {
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/xml;charset=utf-8")],
        el.to_document(),
    )
        .into_response()
}

/// The `machineIdentifier` this node presents, which is what its GDM record
/// advertised: both ask `presented_identifier`. The switch is read per
/// request, so it needs no restart.
async fn machine_identifier(state: &AppState) -> Result<String, ApiError> {
    let instance_id = state.store.instance_id().await?;
    let present_nodes = state
        .applied
        .switch(plurx_core::store::keys::CLUSTER_PRESENT_NODES, false)
        .await?;
    let member_node_id = crate::discovery::member_node_id(
        state
            .cluster
            .deployment_enabled(state.cluster_advertisement),
        state.cluster.role().standing,
        &state.node_id,
    );
    Ok(
        plurx_compat_plex::gdm::presented_identifier(&instance_id, member_node_id, present_nodes)
            .to_owned(),
    )
}

/// GET /identity — unauthenticated identity probe.
///
/// A cluster is one server here: every node answers with the cluster id,
/// unless `cluster.present_nodes` shows each node as its own server. The native
/// API remains authoritative for the replicated logical `instance_id`.
pub async fn identity(State(state): State<AppState>) -> Result<Response, ApiError> {
    let id = machine_identifier(&state).await?;
    Ok(xml(plex::identity_container(&id, version())))
}

/// GET / for Plex clients — server capabilities.
pub async fn root(State(state): State<AppState>) -> Result<Response, ApiError> {
    let id = machine_identifier(&state).await?;
    let name = state
        .store
        .get_setting(plurx_core::store::keys::SERVER_NAME)
        .await?
        .unwrap_or_else(|| state.server_name.clone());
    Ok(xml(plex::root_container(&id, &name, version())))
}

/// GET /library — the library root container clients load before sections.
pub async fn library_root(_user: PlexUser) -> Response {
    let container = plex::Element::new("MediaContainer")
        .attr_i("size", 2)
        .attr("identifier", "com.plexapp.plugins.library")
        .attr("mediaTagPrefix", "/system/bundle/media/flags/")
        .attr("title1", "plurx")
        .child(
            plex::Element::new("Directory")
                .attr("key", "sections")
                .attr("title", "Library Sections"),
        )
        .child(
            plex::Element::new("Directory")
                .attr("key", "recentlyAdded")
                .attr("title", "Recently Added"),
        );
    xml(container)
}

/// GET /library/sections
pub async fn sections(
    _user: PlexUser,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let libs = state.catalogue.list_libraries().await?;
    // Home libraries are skipped: the façade has no honest Plex section type
    // for a folder tree of camera files (see docs/features/HOMEVIDEO-PLAN.md §2).
    let dirs = libs.iter().filter_map(map::section_directory).collect();
    Ok(xml(plex::container(dirs)))
}

/// Look up per-user view state for a set of items.
async fn views(
    state: &AppState,
    user_id: i64,
    items: &[Item],
) -> Result<HashMap<i64, View>, ApiError> {
    let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
    let map = state.store.watch_map(user_id, &ids).await?;
    let lookup: HashMap<i64, _> = map.into_iter().collect();
    Ok(items
        .iter()
        .map(|i| (i.id, View::from(lookup.get(&i.id).copied())))
        .collect())
}

/// Fetch an item, 404ing if it lives in a library the façade doesn't expose.
async fn visible_item(state: &AppState, id: i64, what: &'static str) -> Result<Item, ApiError> {
    let item = state
        .catalogue
        .get_item(id)
        .await?
        .ok_or(ApiError::NotFound(what))?;
    let visible = match state.catalogue.get_library(item.library_id).await? {
        Some(lib) => map::is_plex_visible(lib.kind),
        None => false,
    };
    if visible && item.offloaded_at.is_none() {
        Ok(item)
    } else {
        Err(ApiError::NotFound(what))
    }
}

/// Build the right element for an item (Video with media, or Directory).
async fn element_for(state: &AppState, item: &Item, view: View) -> Result<plex::Element, ApiError> {
    match item.kind {
        ItemKind::Movie | ItemKind::Episode => {
            let files = state.catalogue.files_for_item(item.id).await?;
            Ok(map::video_element(item, &files, view))
        }
        ItemKind::Show | ItemKind::Season => {
            let children = state.catalogue.get_item_children(item.id).await?;
            let playable = children.iter().filter(|c| c.offloaded_at.is_none()).count();
            Ok(map::directory_element(item, Some(playable as i64), view))
        }
        // Home and Books kinds are not exposed through the façade; the
        // handlers above filter them out before we get here.
        ItemKind::Book
        | ItemKind::Audiobook
        | ItemKind::Folder
        | ItemKind::Video
        | ItemKind::Photo => Err(ApiError::NotFound("metadata")),
    }
}

/// GET /library/sections/:id/all
pub async fn section_all(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    match state.catalogue.get_library(id).await? {
        Some(lib) if map::is_plex_visible(lib.kind) => {}
        // Absent, or a library the façade doesn't expose — same answer.
        _ => return Err(ApiError::NotFound("section")),
    }
    // Offloaded titles have no files to play, so a third-party app is
    // never offered one.
    let page = state
        .catalogue
        .list_top_items_filtered(
            id,
            Default::default(),
            0,
            5000,
            None,
            plurx_core::domain::ItemPresence::OnDisk,
        )
        .await?;
    let views = views(&state, user.id, &page.items).await?;
    let mut elements = Vec::with_capacity(page.items.len());
    for item in &page.items {
        let view = views.get(&item.id).copied().unwrap_or_default();
        elements.push(element_for(&state, item, view).await?);
    }
    Ok(xml(plex::container(elements)))
}

/// GET /library/metadata/:key
pub async fn metadata(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Path(key): Path<i64>,
) -> Result<Response, ApiError> {
    let item = visible_item(&state, key, "metadata").await?;
    let view = View::from(state.store.watch_state(user.id, key).await?);
    Ok(xml(plex::container(vec![
        element_for(&state, &item, view).await?,
    ])))
}

/// GET /library/metadata/:key/children
pub async fn children(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Path(key): Path<i64>,
) -> Result<Response, ApiError> {
    visible_item(&state, key, "metadata").await?;
    let mut kids = state.catalogue.get_item_children(key).await?;
    kids.retain(|kid| kid.offloaded_at.is_none());
    let views = views(&state, user.id, &kids).await?;
    let mut elements = Vec::with_capacity(kids.len());
    for item in &kids {
        let view = views.get(&item.id).copied().unwrap_or_default();
        elements.push(element_for(&state, item, view).await?);
    }
    Ok(xml(plex::container(elements)))
}

/// GET /library/parts/:file_id/:mtime/:name — direct play with range support.
pub async fn part(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Path((file_id, _mtime, _name)): Path<(i64, String, String)>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = state
        .catalogue
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("part"))?;
    super::stream::serve_authorized_file_range(&state, user.id, &file, &headers, &method).await
}

/// GET /library/metadata/:key/thumb  and  /art — serve cached artwork.
pub async fn image(
    _user: PlexUser,
    State(state): State<AppState>,
    Path((key, kind)): Path<(i64, String)>,
) -> Result<Response, ApiError> {
    let item = visible_item(&state, key, "image").await?;
    let filename = match kind.as_str() {
        "art" => item.backdrop_path,
        _ => item.poster_path,
    };
    let filename = filename.ok_or(ApiError::NotFound("image"))?;
    super::images::serve_plex_artwork(&state, &filename).await
}

/// GET /photo/:/transcode — Plex image resizer. We proxy the underlying image
/// (the `url` param points at one of our thumb/art paths); resizing is a
/// documented follow-up (clients tolerate the original size).
pub async fn photo_transcode(
    _user: PlexUser,
    State(state): State<AppState>,
    Query(q): Query<PhotoQuery>,
) -> Result<Response, ApiError> {
    // url like "/library/metadata/42/thumb"
    let url = q.url.unwrap_or_default();
    let mut parts = url.trim_start_matches('/').split('/');
    let (Some("library"), Some("metadata")) = (parts.next(), parts.next()) else {
        return Err(ApiError::NotFound("image"));
    };
    let key = parts
        .next()
        .and_then(|k| k.parse::<i64>().ok())
        .ok_or(ApiError::NotFound("image"))?;
    let kind = parts.next().unwrap_or("thumb").to_owned();

    let item = state
        .catalogue
        .get_item(key)
        .await?
        .ok_or(ApiError::NotFound("image"))?;
    let filename = if kind == "art" {
        item.backdrop_path
    } else {
        item.poster_path
    };
    let filename = filename.ok_or(ApiError::NotFound("image"))?;
    super::images::serve_plex_artwork(&state, &filename).await
}

#[derive(serde::Deserialize)]
pub struct PhotoQuery {
    pub url: Option<String>,
}

/// GET /:/timeline — playback progress. Plex sends key, time, duration, state.
pub async fn timeline(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Query(q): Query<TimelineQuery>,
) -> Result<Response, ApiError> {
    if let Some(rating_key) = q
        .rating_key
        .or_else(|| q.key.as_deref().and_then(parse_key))
    {
        if state.store.get_item(rating_key).await?.is_some() {
            state
                .progress
                .put(user.id, rating_key, q.time.unwrap_or(0).max(0), q.duration)
                .await?;
        }
    }
    // Plex clients accept an empty container ack.
    Ok(xml(plex::container(vec![])))
}

#[derive(serde::Deserialize)]
pub struct TimelineQuery {
    #[serde(rename = "ratingKey")]
    pub rating_key: Option<i64>,
    pub key: Option<String>,
    pub time: Option<i64>,
    pub duration: Option<i64>,
    #[allow(dead_code)]
    pub state: Option<String>,
}

/// GET /:/scrobble and /:/unscrobble — mark watched/unwatched. A Plex client
/// offers this on a show as well as an episode, and means the whole thing by
/// it, so these cascade (`set_watched_tree`); for a movie or episode a tree is
/// just the item itself, so nothing changes there.
pub async fn scrobble(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Query(q): Query<ScrobbleQuery>,
) -> Result<Response, ApiError> {
    if let Some(key) = q.key {
        if state.store.get_item(key).await?.is_some() {
            state.store.set_watched_tree(user.id, key, true).await?;
            state.watched.wake();
        }
    }
    Ok(xml(plex::container(vec![])))
}

pub async fn unscrobble(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    Query(q): Query<ScrobbleQuery>,
) -> Result<Response, ApiError> {
    if let Some(key) = q.key {
        if state.store.get_item(key).await?.is_some() {
            state.store.set_watched_tree(user.id, key, false).await?;
            state.watched.wake();
        }
    }
    Ok(xml(plex::container(vec![])))
}

#[derive(serde::Deserialize)]
pub struct ScrobbleQuery {
    pub key: Option<i64>,
    #[allow(dead_code)]
    pub identifier: Option<String>,
}

/// GET /search and /hubs/search — text search.
pub async fn search(
    PlexUser(user): PlexUser,
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let query = raw
        .as_deref()
        .and_then(|q| {
            q.split('&').find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                (k == "query").then(|| urldecode(v))
            })
        })
        .unwrap_or_default();
    let hits = state.catalogue.search_items(&query, 50).await?;
    // Offloaded titles have no file to play: the façade does not list them.
    let mut items: Vec<Item> = hits
        .into_iter()
        .map(|r| r.item)
        .filter(|item| item.offloaded_at.is_none())
        .collect();
    // A show or season whose every episode is offloaded has nothing to play
    // either, and carries no mark of its own.
    let containers: Vec<i64> = items
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::Show | ItemKind::Season))
        .map(|item| item.id)
        .collect();
    if !containers.is_empty() {
        let counts = state.catalogue.offloaded_leaf_counts(&containers).await?;
        items.retain(|item| {
            counts
                .get(&item.id)
                .is_none_or(|count| count.offloaded < count.leaves)
        });
    }
    let views = views(&state, user.id, &items).await?;
    let mut elements = Vec::with_capacity(items.len());
    for item in &items {
        let view = views.get(&item.id).copied().unwrap_or_default();
        elements.push(element_for(&state, item, view).await?);
    }
    Ok(xml(plex::container(elements)))
}

/// What we advertise to Plex clients. Bare semver on purpose: several clients
/// gate features on a numeric comparison of this string, and a git build stamp
/// would not parse.
fn version() -> &'static str {
    crate::version::SEMVER
}

/// Parse a Plex `key` like `/library/metadata/42` into a rating key.
fn parse_key(key: &str) -> Option<i64> {
    key.trim_start_matches('/')
        .strip_prefix("library/metadata/")
        .and_then(|rest| rest.split('/').next())
        .and_then(|k| k.parse().ok())
}

fn urldecode(s: &str) -> String {
    let bytes = s.replace('+', " ");
    let bytes = bytes.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plex_key() {
        assert_eq!(parse_key("/library/metadata/42"), Some(42));
        assert_eq!(parse_key("/library/metadata/42/children"), Some(42));
        assert_eq!(parse_key("/other/7"), None);
    }

    #[test]
    fn urldecodes() {
        assert_eq!(urldecode("the%20matrix"), "the matrix");
        assert_eq!(urldecode("a+b"), "a b");
    }

    /// A deployed voter, over a real one-voter Raft store: `/identity` and `/`
    /// name exactly what this node's GDM answers, whichever way the switch is
    /// set, and following it issues no consistent settings read.
    #[cfg(all(feature = "cluster", any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn a_member_presents_the_same_identifier_over_gdm_and_http() {
        crate::sharing_fixture_clock::run_plural_fixture("plex-member-identity", || async {
            use crate::discovery;
            use plurx_core::store::keys;
            use std::time::Duration;

            async fn machine_identifier_of(response: Response) -> String {
                let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                    .await
                    .expect("body");
                let body = String::from_utf8(body.to_vec()).expect("utf8");
                body.split_once("machineIdentifier=\"")
                    .and_then(|(_, rest)| rest.split_once('"'))
                    .unwrap_or_else(|| panic!("no machineIdentifier in {body}"))
                    .0
                    .to_owned()
            }

            let root = crate::test_tempdir().expect("member fixture");
            let mut config = plurx_core::config::Config::default();
            config.storage.data_dir = root.path().join("data");
            std::fs::create_dir_all(&config.storage.data_dir).expect("data directory");
            let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("Raft port");
            let api = std::net::TcpListener::bind("127.0.0.1:0").expect("API port");
            config.cluster.raft_bind = raft.local_addr().expect("Raft address");
            config.cluster.api_bind = api.local_addr().expect("API address");
            config.cluster.advertise_host = "localhost".into();
            config.cluster.listeners = plurx_core::config::ClusterListeners::owned(raft, api);
            let selected = crate::sharing_fixture_clock::select_applied_singleton(&config)
                .await
                .expect("one real voter");
            let mut state = AppState::from_selected_store_for_test(
                &config,
                &selected,
                crate::create_dirs_for_config(&config).expect("state directories"),
            );
            // The node that founds a cluster keeps the id it had alone, which is
            // the cluster's. Stand in for a node that joined.
            state.node_id = "joined-node".into();
            assert_eq!(
                state.cluster.role().standing,
                crate::cluster::Standing::Voter
            );
            let instance_id = state.store.instance_id().await.expect("instance id");
            assert_ne!(instance_id, state.node_id);

            let socket = tokio::net::UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("GDM socket");
            let address = socket.local_addr().expect("GDM address");
            let responder = discovery::Gdm {
                identity: discovery::Identity {
                    instance_id: instance_id.clone(),
                    node_id: state.node_id.clone(),
                    deployed: state
                        .cluster
                        .deployment_enabled(state.cluster_advertisement),
                    store: state.store.clone(),
                    cluster: state.cluster.clone(),
                },
                advertised: discovery::Advertised {
                    name: "Member".into(),
                    present_nodes: false,
                },
                http_port: 32400,
                port: address.port(),
            };
            let standing = state.cluster.standing_watch();
            let counts = plurx_core::store::HttpStoreOperationCounts::default();
            let serving = plurx_core::store::scope_http_store_operations(counts.clone(), async {
                discovery::gdm_run(&socket, responder, &standing).await
            });
            let client = tokio::net::UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("client");
            client.connect(address).await.expect("connect");
            let resource_identifier = || async {
                client
                    .send(b"M-SEARCH * HTTP/1.0\r\n\r\n")
                    .await
                    .expect("search");
                let mut buf = [0; 2048];
                let read = client.recv(&mut buf).await.expect("a GDM reply");
                String::from_utf8_lossy(&buf[..read])
                    .lines()
                    .find_map(|line| line.strip_prefix("Resource-Identifier: "))
                    .expect("Resource-Identifier")
                    .to_owned()
            };
            let checks = async {
                for (switch, expected) in [
                    (None, &instance_id),
                    (Some("1"), &state.node_id),
                    (Some("0"), &instance_id),
                ] {
                    if let Some(value) = switch {
                        state
                            .store
                            .put_setting(keys::CLUSTER_PRESENT_NODES, value)
                            .await
                            .expect("switch");
                    }
                    while resource_identifier().await != *expected {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    let probe = identity(State(state.clone())).await.expect("/identity");
                    let capabilities = super::root(State(state.clone())).await.expect("/");
                    assert_eq!(machine_identifier_of(probe).await, *expected, "{switch:?}");
                    assert_eq!(
                        machine_identifier_of(capabilities).await,
                        *expected,
                        "{switch:?}"
                    );
                }
            };
            tokio::select! {
                result = serving => panic!("the responder stopped: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(60), checks) => {
                    result.expect("GDM and the facade agree");
                }
            }
            let reads = counts.method_snapshot();
            assert!(
                reads
                    .iter()
                    .any(|(method, _)| *method == "local_setting_hint"),
                "the responder read this replica: {reads:?}"
            );
            assert!(
                reads.iter().all(|(_, [_, authority, _])| *authority == 0),
                "the responder made a consistent read: {reads:?}"
            );
            drop(state);
            selected.shutdown().await.expect("fixture shutdown");
        });
    }
}

//! A Plex Media Server, read as a client: identity, library sections, item
//! lists, item details, and artwork (plan §5, §6).
//!
//! Every request goes to one [`ServerTarget`] chosen from plex.tv's
//! advertised connections by [`crate::net::candidates`] and
//! [`select_connection`]. A `plex.direct` host is pinned to its decoded
//! address; TLS still verifies the hostname. Wire types read only what
//! Cinema maps and tolerate every other field. A shape Cinema cannot read is
//! [`PmsError::Protocol`], never a panic.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::net::{Candidate, ConnectionClass};
use crate::token::PlexToken;
use crate::tv::ClientInfo;

/// Largest JSON body read from a server (a 200-item batch is well under).
pub(crate) const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
/// Largest image body read from a server.
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Each connection probe's deadline (plan §5).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// At most this many probes at once (plan §5).
pub const PROBE_PARALLELISM: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum PmsError {
    /// The server refused the token (401): it is no longer valid for this
    /// server.
    #[error("the Plex server refused the sign-in")]
    Unauthorized,
    /// The server refused this request to a token it accepts (403): an
    /// entitlement, not a sign-in (a remote viewer's part, F7, or another
    /// account's sessions). Kept apart from [`PmsError::Unauthorized`] so a
    /// caller never treats a refusal of access as a rejected token.
    #[error("the Plex server refused access")]
    Forbidden,
    #[error("not found on the Plex server")]
    NotFound,
    #[error("the Plex server answered HTTP {0}")]
    Status(u16),
    #[error("unexpected Plex server response: {0}")]
    Protocol(String),
    #[error("could not reach the Plex server: {0}")]
    Transport(String),
    /// The server at this connection is not the one the import names.
    #[error("a different Plex server answered")]
    WrongServer,
}

impl From<crate::metrics::SendError> for PmsError {
    fn from(error: crate::metrics::SendError) -> Self {
        match error {
            crate::metrics::SendError::Transport(text) => PmsError::Transport(text),
            crate::metrics::SendError::Deadline => {
                PmsError::Transport("the Plex server did not answer".into())
            }
        }
    }
}

/// Where requests go: a base URL and, for a `plex.direct` name, the address
/// its host must resolve to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTarget {
    pub base_url: String,
    pub resolve: Option<(String, SocketAddr)>,
    pub class: ConnectionClass,
}

impl From<&Candidate> for ServerTarget {
    fn from(c: &Candidate) -> Self {
        Self {
            base_url: c.base_url.clone(),
            resolve: Some((c.host.clone(), c.pinned)),
            class: c.class,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub machine_identifier: String,
    #[serde(default)]
    pub version: Option<String>,
}

/// A library section.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub updated_at: Option<i64>,
    /// When the section was last scanned.
    #[serde(default)]
    pub scanned_at: Option<i64>,
    /// A counter Plex moves when titles are added, changed or removed.
    #[serde(default)]
    pub content_changed_at: Option<i64>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Tag {
    pub tag: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GuidRef {
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub index: Option<i64>,
    #[serde(default)]
    pub start_time_offset: Option<i64>,
    #[serde(default)]
    pub end_time_offset: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub start_time_offset: Option<i64>,
    #[serde(default)]
    pub end_time_offset: Option<i64>,
}

/// One stream of a part: `stream_type` 1 video, 2 audio, 3 subtitle.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    pub id: i64,
    pub stream_type: i64,
    #[serde(default)]
    pub index: Option<i64>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub language_code: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub display_title: Option<String>,
    #[serde(default)]
    pub default: Option<bool>,
    #[serde(default)]
    pub forced: Option<bool>,
    #[serde(default)]
    pub channels: Option<i64>,
    #[serde(default)]
    pub audio_channel_layout: Option<String>,
    #[serde(default)]
    pub sampling_rate: Option<i64>,
    #[serde(default)]
    pub bit_depth: Option<i64>,
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub color_trc: Option<String>,
    #[serde(default)]
    pub color_primaries: Option<String>,
    #[serde(default)]
    pub scan_type: Option<String>,
    /// Present for a sidecar subtitle file.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default, rename = "DOVIPresent")]
    pub dovi_present: Option<bool>,
    #[serde(default, rename = "DOVIProfile")]
    pub dovi_profile: Option<i64>,
    #[serde(default, rename = "DOVILevel")]
    pub dovi_level: Option<i64>,
    #[serde(default, rename = "DOVIBLCompatID")]
    pub dovi_bl_compat_id: Option<i64>,
    #[serde(default, rename = "DOVIELPresent")]
    pub dovi_el_present: Option<bool>,
    #[serde(default, rename = "DOVIRPUPresent")]
    pub dovi_rpu_present: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub id: i64,
    pub key: String,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default, rename = "Stream")]
    pub streams: Vec<Stream>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    pub id: i64,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub bitrate: Option<i64>,
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub video_codec: Option<String>,
    #[serde(default)]
    pub video_profile: Option<String>,
    #[serde(default, rename = "Part")]
    pub parts: Vec<Part>,
}

/// A movie, show, season or episode.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub rating_key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub title_sort: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub index: Option<i32>,
    #[serde(default)]
    pub parent_index: Option<i32>,
    #[serde(default)]
    pub parent_rating_key: Option<String>,
    #[serde(default)]
    pub grandparent_rating_key: Option<String>,
    /// An episode's series, which Plex names on the episode itself.
    #[serde(default)]
    pub grandparent_title: Option<String>,
    #[serde(default, rename = "librarySectionID")]
    pub library_section_id: Option<i64>,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub originally_available_at: Option<String>,
    #[serde(default)]
    pub added_at: Option<i64>,
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub art: Option<String>,
    #[serde(default)]
    pub leaf_count: Option<i64>,
    #[serde(default)]
    pub child_count: Option<i64>,
    #[serde(default, rename = "Genre")]
    pub genres: Vec<Tag>,
    #[serde(default, rename = "Guid")]
    pub guids: Vec<GuidRef>,
    #[serde(default, rename = "Media")]
    pub media: Vec<Media>,
    #[serde(default, rename = "Chapter")]
    pub chapters: Vec<Chapter>,
    #[serde(default, rename = "Marker")]
    pub markers: Vec<Marker>,
    /// Where the reading account left off, in milliseconds (T4d). Plex
    /// answers it per account: the token's own history, never another's.
    #[serde(default)]
    pub view_offset: Option<i64>,
    /// How often the reading account finished it.
    #[serde(default)]
    pub view_count: Option<i64>,
    /// When the reading account last watched it, in **seconds** since the
    /// epoch (callers convert to milliseconds).
    #[serde(default)]
    pub last_viewed_at: Option<i64>,
}

/// One page of a list, with the container's own offsets.
#[derive(Debug, Clone)]
pub struct MetadataPage {
    pub items: Vec<Metadata>,
    pub offset: i64,
    pub total_size: Option<i64>,
    pub section_id: Option<i64>,
    pub section_uuid: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Envelope<T> {
    #[serde(rename = "MediaContainer")]
    pub(crate) container: T,
}

#[derive(Deserialize)]
struct SectionsContainer {
    #[serde(default, rename = "Directory")]
    directories: Vec<Section>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetadataContainer {
    #[serde(default, rename = "Metadata")]
    metadata: Vec<Metadata>,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    total_size: Option<i64>,
    #[serde(default, rename = "librarySectionID")]
    library_section_id: Option<i64>,
    #[serde(default, rename = "librarySectionUUID")]
    library_section_uuid: Option<String>,
}

/// Root-list order; Plex sorts server-side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSort {
    Title,
    AddedDesc,
    YearDesc,
}

impl ListSort {
    fn param(self) -> &'static str {
        match self {
            Self::Title => "titleSort",
            Self::AddedDesc => "addedAt:desc",
            Self::YearDesc => "year:desc,titleSort",
        }
    }
}

/// One page of a section's top-level items: `plex_type` 1 is movies, 2
/// shows; `title` filters by substring.
#[derive(Debug, Clone)]
pub struct ListQuery<'a> {
    pub section: &'a str,
    pub plex_type: u8,
    pub sort: ListSort,
    pub title: Option<&'a str>,
    pub start: i64,
    pub size: i64,
}

/// A rating key or section key as Plex writes it: decimal, no sign.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 19 && key.bytes().all(|b| b.is_ascii_digit())
}

pub struct PmsClient {
    http: reqwest::Client,
    base: String,
    info: ClientInfo,
    target: ServerTarget,
}

impl PmsClient {
    /// A client for one connection, with a whole-request deadline.
    pub fn new(
        info: &ClientInfo,
        target: &ServerTarget,
        timeout: Duration,
    ) -> Result<Self, PmsError> {
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent("plurx")
            .redirect(reqwest::redirect::Policy::none());
        if let Some((host, addr)) = &target.resolve {
            builder = builder.resolve(host, *addr);
        }
        let http = builder
            .build()
            .map_err(|e| PmsError::Transport(e.without_url().to_string()))?;
        Ok(Self {
            http,
            base: target.base_url.trim_end_matches('/').to_owned(),
            info: info.clone(),
            target: target.clone(),
        })
    }

    pub fn target(&self) -> &ServerTarget {
        &self.target
    }

    pub(crate) fn request(&self, path: &str, token: Option<&PlexToken>) -> reqwest::RequestBuilder {
        self.request_method(reqwest::Method::GET, path, token)
    }

    pub(crate) fn request_method(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&PlexToken>,
    ) -> reqwest::RequestBuilder {
        let req = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .header("Accept", "application/json")
            .header("X-Plex-Client-Identifier", &self.info.client_identifier)
            .header("X-Plex-Product", &self.info.product)
            .header("X-Plex-Version", &self.info.version)
            .header("X-Plex-Platform", &self.info.platform)
            .header("X-Plex-Device-Name", &self.info.device_name);
        match token {
            Some(t) => req.header("X-Plex-Token", t.expose()),
            None => req,
        }
    }

    pub(crate) async fn body(
        req: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<(Vec<u8>, Option<String>), PmsError> {
        let mut res = crate::metrics::send(req, None)
            .await
            .map_err(PmsError::from)?;
        match res.status().as_u16() {
            401 => return Err(PmsError::Unauthorized),
            403 => return Err(PmsError::Forbidden),
            404 => return Err(PmsError::NotFound),
            s if !(200..300).contains(&s) => return Err(PmsError::Status(s)),
            _ => {}
        }
        if res.content_length().is_some_and(|n| n > limit as u64) {
            return Err(PmsError::Protocol("response too large".into()));
        }
        let content_type = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut out = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| PmsError::Transport(e.without_url().to_string()))?
        {
            if out.len() + chunk.len() > limit {
                return Err(PmsError::Protocol("response too large".into()));
            }
            out.extend_from_slice(&chunk);
        }
        Ok((out, content_type))
    }

    pub(crate) async fn json<T: serde::de::DeserializeOwned>(
        req: reqwest::RequestBuilder,
    ) -> Result<T, PmsError> {
        let (body, _) = Self::body(req, MAX_JSON_BYTES).await?;
        let envelope: Envelope<T> =
            serde_json::from_slice(&body).map_err(|e| PmsError::Protocol(e.to_string()))?;
        Ok(envelope.container)
    }

    /// `GET /identity` without a token (plan §5): who answers here.
    pub async fn identity(&self) -> Result<Identity, PmsError> {
        Self::json(self.request("/identity", None)).await
    }

    pub async fn sections(&self, token: &PlexToken) -> Result<Vec<Section>, PmsError> {
        let c: SectionsContainer =
            Self::json(self.request("/library/sections", Some(token))).await?;
        Ok(c.directories)
    }

    fn page(c: MetadataContainer) -> MetadataPage {
        MetadataPage {
            offset: c.offset.unwrap_or(0),
            total_size: c.total_size,
            section_id: c.library_section_id,
            section_uuid: c.library_section_uuid,
            items: c.metadata,
        }
    }

    /// Top-level items of a section.
    pub async fn section_items(
        &self,
        token: &PlexToken,
        query: &ListQuery<'_>,
    ) -> Result<MetadataPage, PmsError> {
        if !valid_key(query.section) {
            return Err(PmsError::Protocol("invalid section key".into()));
        }
        let mut params = vec![
            ("type", query.plex_type.to_string()),
            ("sort", query.sort.param().to_owned()),
        ];
        if let Some(title) = query.title.filter(|t| !t.is_empty()) {
            params.push(("title", title.to_owned()));
        }
        let req = self
            .request(
                &format!("/library/sections/{}/all", query.section),
                Some(token),
            )
            .query(&params)
            .header("X-Plex-Container-Start", query.start.to_string())
            .header("X-Plex-Container-Size", query.size.to_string());
        Ok(Self::page(Self::json(req).await?))
    }

    /// Children of a show (seasons) or season (episodes).
    pub async fn children(
        &self,
        token: &PlexToken,
        rating_key: &str,
        start: i64,
        size: i64,
    ) -> Result<MetadataPage, PmsError> {
        if !valid_key(rating_key) {
            return Err(PmsError::Protocol("invalid rating key".into()));
        }
        let req = self
            .request(
                &format!("/library/metadata/{rating_key}/children"),
                Some(token),
            )
            .header("X-Plex-Container-Start", start.to_string())
            .header("X-Plex-Container-Size", size.to_string());
        Ok(Self::page(Self::json(req).await?))
    }

    /// One item with streams, chapters and markers; `None` if it is gone or
    /// not visible to this token.
    pub async fn item(
        &self,
        token: &PlexToken,
        rating_key: &str,
    ) -> Result<Option<MetadataPage>, PmsError> {
        if !valid_key(rating_key) {
            return Err(PmsError::Protocol("invalid rating key".into()));
        }
        let req = self
            .request(&format!("/library/metadata/{rating_key}"), Some(token))
            .query(&[
                ("includeChapters", "1"),
                ("includeMarkers", "1"),
                ("includeGuids", "1"),
            ]);
        match Self::json::<MetadataContainer>(req).await {
            Ok(c) => Ok(Some(Self::page(c))),
            Err(PmsError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Several items in one request (at most 200 keys). Missing keys are
    /// simply absent from the answer.
    pub async fn items(
        &self,
        token: &PlexToken,
        rating_keys: &[&str],
    ) -> Result<Vec<Metadata>, PmsError> {
        if rating_keys.is_empty() {
            return Ok(Vec::new());
        }
        if rating_keys.len() > 200 || !rating_keys.iter().all(|k| valid_key(k)) {
            return Err(PmsError::Protocol("invalid rating keys".into()));
        }
        let req = self.request(
            &format!("/library/metadata/{}", rating_keys.join(",")),
            Some(token),
        );
        match Self::json::<MetadataContainer>(req).await {
            Ok(c) => Ok(c.metadata),
            Err(PmsError::NotFound) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// An item's poster or background, resized by the server. `kind` is
    /// `thumb` or `art`; the path is rebuilt from validated parts, never
    /// taken from a stored string (plan §6.3).
    pub async fn artwork(
        &self,
        token: &PlexToken,
        rating_key: &str,
        kind: &str,
        stamp: i64,
        width: u32,
        height: u32,
    ) -> Result<(Vec<u8>, Option<String>), PmsError> {
        if !valid_key(rating_key) || !matches!(kind, "thumb" | "art") || stamp < 0 {
            return Err(PmsError::Protocol("invalid artwork reference".into()));
        }
        let url = format!("/library/metadata/{rating_key}/{kind}/{stamp}");
        let req = self
            .request("/photo/:/transcode", Some(token))
            .query(&[
                ("url", url),
                ("width", width.to_string()),
                ("height", height.to_string()),
                ("minSize", "1".into()),
                ("upscale", "0".into()),
            ])
            .header("Accept", "image/jpeg,image/png,image/webp");
        Self::body(req, MAX_IMAGE_BYTES).await
    }

    /// Mark `rating_key` watched in the token's own account (T4d): Plex
    /// counts a view and clears that account's resume point. Any 2xx is
    /// done, its body unread; a 401 ([`PmsError::Unauthorized`]) and a 403
    /// ([`PmsError::Forbidden`]) stay apart, as everywhere else.
    pub async fn scrobble(&self, token: &PlexToken, rating_key: &str) -> Result<(), PmsError> {
        self.mark("/:/scrobble", token, rating_key).await
    }

    /// Mark `rating_key` unwatched in the token's own account (T4d): Plex
    /// clears that account's view count and resume point.
    pub async fn unscrobble(&self, token: &PlexToken, rating_key: &str) -> Result<(), PmsError> {
        self.mark("/:/unscrobble", token, rating_key).await
    }

    async fn mark(&self, path: &str, token: &PlexToken, rating_key: &str) -> Result<(), PmsError> {
        if !valid_key(rating_key) {
            return Err(PmsError::Protocol("invalid rating key".into()));
        }
        let req = self.request(path, Some(token)).query(&[
            ("key", rating_key),
            ("identifier", "com.plexapp.plugins.library"),
        ]);
        // The status is the answer: a 2xx is done, and its body is never
        // read (nothing in it is used, so its size cannot fail a mark).
        let res = crate::metrics::send(req, None)
            .await
            .map_err(PmsError::from)?;
        match res.status().as_u16() {
            200..=299 => Ok(()),
            401 => Err(PmsError::Unauthorized),
            403 => Err(PmsError::Forbidden),
            404 => Err(PmsError::NotFound),
            s => Err(PmsError::Status(s)),
        }
    }
}

/// Probe the candidates (at most [`PROBE_PARALLELISM`] at a time,
/// [`PROBE_TIMEOUT`] each) and return the best one that answers `/identity`
/// as `machine_identifier`: by class (local, remote, relay), then latency.
pub async fn select_connection(
    info: &ClientInfo,
    targets: Vec<ServerTarget>,
    machine_identifier: &str,
) -> Result<ServerTarget, PmsError> {
    let mut found: Vec<(ConnectionClass, Duration, ServerTarget)> = Vec::new();
    let mut last = PmsError::Transport("no connection to try".into());
    for chunk in targets.chunks(PROBE_PARALLELISM) {
        let mut probes = tokio::task::JoinSet::new();
        for target in chunk {
            let target = target.clone();
            let info = info.clone();
            let expected = machine_identifier.to_owned();
            probes.spawn(async move {
                let started = Instant::now();
                let client = PmsClient::new(&info, &target, PROBE_TIMEOUT)?;
                let identity = client.identity().await?;
                if identity.machine_identifier != expected {
                    return Err(PmsError::WrongServer);
                }
                Ok((target.class, started.elapsed(), target))
            });
        }
        while let Some(joined) = probes.join_next().await {
            match joined {
                Ok(Ok(hit)) => found.push(hit),
                Ok(Err(error)) => last = error,
                Err(error) => last = PmsError::Transport(error.to_string()),
            }
        }
        // A local connection is the best there is; stop probing.
        if found
            .iter()
            .any(|(class, _, _)| *class == ConnectionClass::Local)
        {
            break;
        }
    }
    found.sort_by_key(|(class, latency, _)| (*class, *latency));
    found.into_iter().next().map(|(_, _, t)| t).ok_or(last)
}

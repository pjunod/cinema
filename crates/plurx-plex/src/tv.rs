//! plex.tv: PIN linking, the account, and the servers it can reach.
//!
//! These endpoints are not in Plex's published OpenAPI document (which covers
//! the Media Server only). They are long-stable and used by every third-party
//! Plex client; the fixtures under `tests/fixtures/tv` are scrubbed captures
//! of real responses (plan §14). Any shape this module cannot read becomes
//! [`TvError::Protocol`], never a panic.

use std::time::Duration;

use serde::Deserialize;

use crate::token::PlexToken;

/// How Cinema introduces itself to Plex on every request.
///
/// `client_identifier` must be stable for an installation: plex.tv lists each
/// identifier as one authorized device on the account.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub client_identifier: String,
    pub product: String,
    pub version: String,
    pub platform: String,
    pub device_name: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TvError {
    /// plex.tv refused the token (signed out, revoked or expired).
    #[error("Plex refused the sign-in")]
    Unauthorized,
    /// The PIN expired or was never issued.
    #[error("the Plex link code expired")]
    PinExpired,
    #[error("plex.tv answered HTTP {0}")]
    Status(u16),
    /// A response Cinema does not understand.
    #[error("unexpected plex.tv response: {0}")]
    Protocol(String),
    #[error("could not reach plex.tv: {0}")]
    Transport(String),
}

impl From<crate::metrics::SendError> for TvError {
    fn from(error: crate::metrics::SendError) -> Self {
        match error {
            crate::metrics::SendError::Transport(text) => TvError::Transport(text),
            crate::metrics::SendError::Deadline => {
                TvError::Transport("plex.tv did not answer".into())
            }
        }
    }
}

/// A link code to show the user (`plex.tv/link`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub id: i64,
    pub code: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// What polling a PIN found.
#[derive(Debug)]
pub enum PinState {
    Pending,
    Linked(PlexToken),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Subscription {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub status: Option<String>,
}

/// The linked account. The account token in plex.tv's reply is deliberately
/// not kept here: the caller already holds it.
#[derive(Debug, Clone, Deserialize)]
pub struct PlexAccount {
    pub id: i64,
    pub uuid: String,
    pub username: String,
    #[serde(default)]
    pub subscription: Subscription,
}

/// One way to reach a server, as plex.tv advertises it.
#[derive(Debug, Clone, Deserialize)]
pub struct Connection {
    pub protocol: String,
    pub address: String,
    pub port: u16,
    pub uri: String,
    #[serde(default)]
    pub local: bool,
    #[serde(default)]
    pub relay: bool,
    #[serde(default, rename = "IPv6")]
    pub ipv6: bool,
}

/// A Plex Media Server the account can reach, owned or shared with it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub name: String,
    pub client_identifier: String,
    #[serde(default)]
    pub product_version: Option<String>,
    #[serde(default)]
    pub provides: String,
    #[serde(default)]
    pub owned: bool,
    /// The per-server token for this account; absent for some non-server
    /// resources.
    #[serde(default, deserialize_with = "optional_token")]
    pub access_token: Option<PlexToken>,
    #[serde(default)]
    pub presence: bool,
    #[serde(default)]
    pub https_required: bool,
    #[serde(default)]
    pub public_address_matches: bool,
    #[serde(default)]
    pub dns_rebinding_protection: bool,
    #[serde(default)]
    pub connections: Vec<Connection>,
}

impl Resource {
    pub fn is_server(&self) -> bool {
        self.provides.split(',').any(|p| p.trim() == "server")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinPoll {
    #[serde(default, deserialize_with = "optional_token")]
    auth_token: Option<PlexToken>,
}

/// `null`, a missing field and `""` all mean "no token yet".
fn optional_token<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<PlexToken>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.and_then(PlexToken::new))
}

pub struct PlexTvClient {
    http: reqwest::Client,
    base: String,
    info: ClientInfo,
}

impl PlexTvClient {
    pub const DEFAULT_BASE: &'static str = "https://plex.tv";

    /// `base` is `https://plex.tv` in production and a loopback test server
    /// in tests.
    pub fn new(info: ClientInfo, base: &str) -> Result<Self, TvError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("plurx")
            // The token rides in a header; a redirect must never carry it to
            // another host. A 3xx is a protocol error instead.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| TvError::Transport(e.without_url().to_string()))?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            info,
        })
    }

    fn request(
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

    async fn send<T: serde::de::DeserializeOwned>(
        req: reqwest::RequestBuilder,
    ) -> Result<T, TvError> {
        let mut res = crate::metrics::send(req, None)
            .await
            .map_err(TvError::from)?;
        match res.status().as_u16() {
            401 | 403 => return Err(TvError::Unauthorized),
            404 => return Err(TvError::PinExpired),
            s if (300..400).contains(&s) => return Err(redirect_refused(s)),
            s if !(200..300).contains(&s) => return Err(TvError::Status(s)),
            _ => {}
        }
        let limit = crate::pms::MAX_JSON_BYTES;
        if res.content_length().is_some_and(|n| n > limit as u64) {
            return Err(TvError::Protocol("response too large".into()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| TvError::Transport(e.without_url().to_string()))?
        {
            if body.len() + chunk.len() > limit {
                return Err(TvError::Protocol("response too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|e| TvError::Protocol(e.to_string()))
    }

    /// Create a short, typeable code for `plex.tv/link`.
    pub async fn create_pin(&self) -> Result<Pin, TvError> {
        Self::send(self.request(reqwest::Method::POST, "/api/v2/pins?strong=false", None)).await
    }

    /// Poll a PIN. [`TvError::PinExpired`] once plex.tv has dropped it.
    pub async fn poll_pin(&self, id: i64) -> Result<PinState, TvError> {
        let poll: PinPoll =
            Self::send(self.request(reqwest::Method::GET, &format!("/api/v2/pins/{id}"), None))
                .await?;
        Ok(match poll.auth_token {
            Some(token) => PinState::Linked(token),
            None => PinState::Pending,
        })
    }

    /// The account a token belongs to; [`TvError::Unauthorized`] if it no
    /// longer works.
    pub async fn account(&self, token: &PlexToken) -> Result<PlexAccount, TvError> {
        Self::send(self.request(reqwest::Method::GET, "/api/v2/user", Some(token))).await
    }

    /// Plex Media Servers the account can reach, owned or shared with it.
    pub async fn servers(&self, token: &PlexToken) -> Result<Vec<Resource>, TvError> {
        let all: Vec<Resource> = Self::send(self.request(
            reqwest::Method::GET,
            "/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1",
            Some(token),
        ))
        .await?;
        Ok(all.into_iter().filter(Resource::is_server).collect())
    }

    /// Sign this installation out of the account (best effort on unlink).
    pub async fn sign_out(&self, token: &PlexToken) -> Result<(), TvError> {
        let res = crate::metrics::send(
            self.request(
                reqwest::Method::DELETE,
                "/api/v2/users/signout",
                Some(token),
            ),
            None,
        )
        .await
        .map_err(TvError::from)?;
        match res.status().as_u16() {
            s if (200..300).contains(&s) || s == 401 => Ok(()),
            s if (300..400).contains(&s) => Err(redirect_refused(s)),
            s => Err(TvError::Status(s)),
        }
    }
}

/// plex.tv answers its API directly; a redirect is never followed, because
/// following it would hand the account token to wherever it points.
fn redirect_refused(status: u16) -> TvError {
    TvError::Protocol(format!("plex.tv redirected (HTTP {status}); not followed"))
}

//! Linking a Cinema user to their own Plex account (plan §4.2).
//!
//! One instance, on the daemon's `AppState` (plurxd-http). A link is a plex.tv PIN the
//! user enters at `plex.tv/link`; a background task polls it every two
//! seconds until it is claimed or expires. The account token is sealed to
//! the user and the Plex account before it is stored, and is used only for
//! that user's own requests.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use plurx_core::domain::PlexAccountLink;
use plurx_core::secrets::{CredentialKey, PlexSecret};
use plurx_core::store::Store;
use plurx_plex::{ClientInfo, PinState, PlexToken, PlexTvClient, TvError};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, OnceCell};

/// At most this many PINs are polled at once across the server.
const MAX_PENDING: usize = 8;
/// A user may start a new link at most this often.
const LINK_START_SPACING: Duration = Duration::from_secs(10);
const POLL_EVERY: Duration = Duration::from_secs(2);
/// Upper bound on a PIN's life, whatever plex.tv says.
const MAX_PIN_LIFE: Duration = Duration::from_secs(30 * 60);
/// How long a viewer's plex.tv resources answer is reused (T4b; the PF-21
/// TTL): it bridges the decision to the Start. A server the answer does not
/// list stays unlisted for as long.
const RESOURCES_TTL: Duration = Duration::from_secs(60);
/// How long an unreachable plex.tv is remembered before it is asked again.
pub const UNREACHABLE_TTL: Duration = Duration::from_secs(8);
/// One plex.tv resources request, whatever the client's own timeout: a
/// Start waits on it.
const RESOURCES_TIMEOUT: Duration = Duration::from_secs(5);

/// Where a viewer's own link stands for one Plex server (T4b, design
/// §2.1). The token is never stored: it lives in this answer and in the
/// session that plays with it.
#[derive(Clone)]
pub enum ServerAccess {
    /// The viewer has no link.
    NotLinked,
    /// The link's resources do not list the server (or list it without a
    /// token).
    NotListed,
    /// The link's resources list the server with this account's own token.
    Listed {
        account_uuid: String,
        token: PlexToken,
    },
}

/// One user's plex.tv resources answer, for the link it was read with.
struct CachedResources {
    /// The sealed link token the answer was read with: a re-link (even to
    /// the same account) seals anew, so its answer never matches.
    sealed: String,
    account_uuid: String,
    read_at: Instant,
    answer: Result<Vec<plurx_plex::Resource>, CachedFailure>,
    /// A plex.tv refusal a quiet ask read and did not record on the link:
    /// quiet asks reuse it, the next recording ask reads plex.tv again and
    /// records what it says.
    unrecorded: bool,
}

#[derive(Clone, Copy)]
enum CachedFailure {
    Rejected,
    Unreachable,
}

impl CachedResources {
    fn current(&self, link: &PlexAccountLink, now: Instant) -> bool {
        let ttl = match self.answer {
            Err(CachedFailure::Unreachable) => UNREACHABLE_TTL,
            Ok(_) | Err(CachedFailure::Rejected) => RESOURCES_TTL,
        };
        self.sealed == link.token.as_stored()
            && self.account_uuid == link.account_uuid
            && now.saturating_duration_since(self.read_at) < ttl
    }
}

/// A link the user has started and not finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPlexLink {
    pub code: String,
    pub expires_at_ms: i64,
    /// Why the attempt stopped, once it has.
    pub error: Option<String>,
}

/// What the settings card shows. Never carries a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlexAccountStatus {
    pub linked: Option<LinkedPlexAccount>,
    pub pending: Option<PendingPlexLink>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPlexAccount {
    pub username: String,
    pub linked_at_ms: i64,
    pub last_checked_at_ms: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PlexLinkError {
    #[error("too many Plex links are in progress; try again shortly")]
    Busy,
    #[error("wait a few seconds before starting another Plex link")]
    TooSoon,
    #[error("could not reach plex.tv")]
    Unreachable,
    #[error("Cinema could not save the Plex link")]
    Store,
}

/// Why a linked account's servers could not be listed.
#[derive(Debug, thiserror::Error)]
pub enum PlexServersError {
    #[error("Plex refused this account's sign-in; link it again")]
    Rejected,
    #[error("could not reach plex.tv")]
    Unreachable,
    #[error("Cinema could not read the Plex link")]
    Store,
}

struct Attempt {
    pending: PendingPlexLink,
    /// Distinguishes a restarted attempt from the task polling the old one.
    generation: u64,
    started: Instant,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub struct PlexAccountManager {
    store: Arc<dyn Store>,
    key: Arc<CredentialKey>,
    base: String,
    client: OnceCell<Arc<PlexTvClient>>,
    attempts: Mutex<HashMap<i64, Attempt>>,
    /// Held for a whole `link_start`, so the pending cap and per-user spacing
    /// are checked and the new attempt recorded with no start in between.
    /// Starts are rare and plex.tv answers within the client timeout.
    start_gate: Mutex<()>,
    generation: std::sync::atomic::AtomicU64,
    poll_every: Duration,
    start_spacing: Duration,
    /// Viewers' plex.tv resources, per user (T4b). Each user's slot is its
    /// own lock, held across the fetch: one plex.tv request per user at a
    /// time, and the others wait for its answer.
    resources: std::sync::Mutex<HashMap<i64, Arc<Mutex<Option<CachedResources>>>>>,
    /// How long one resources request may take ([`RESOURCES_TIMEOUT`]).
    resources_timeout: Duration,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The identifier plex.tv lists as one authorized device for this server.
/// Stable for the logical server (every cluster member uses the same one),
/// and one-way so it does not reveal the instance id.
pub fn client_identifier(instance_id: &str) -> String {
    let digest = Sha256::digest(format!("plurx.plex.client.v1\0{instance_id}"));
    format!("cinema-{}", hex::encode(&digest[..16]))
}

impl PlexAccountManager {
    pub fn new(store: Arc<dyn Store>, key: Arc<CredentialKey>, base: String) -> Self {
        Self {
            store,
            key,
            base,
            client: OnceCell::new(),
            attempts: Mutex::new(HashMap::new()),
            start_gate: Mutex::new(()),
            generation: std::sync::atomic::AtomicU64::new(0),
            poll_every: POLL_EVERY,
            start_spacing: LINK_START_SPACING,
            resources: std::sync::Mutex::new(HashMap::new()),
            resources_timeout: RESOURCES_TIMEOUT,
        }
    }

    /// A slower plex.tv than production tolerates, so a test can make a
    /// Start wait past the store's authority window without a timeout.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_resources_timeout(mut self, timeout: Duration) -> Self {
        self.resources_timeout = timeout;
        self
    }

    #[cfg(test)]
    fn with_timings(mut self, poll_every: Duration, start_spacing: Duration) -> Self {
        self.poll_every = poll_every;
        self.start_spacing = start_spacing;
        self
    }

    async fn client(&self) -> Result<Arc<PlexTvClient>, PlexLinkError> {
        self.client
            .get_or_try_init(|| async {
                let instance = self
                    .store
                    .instance_id()
                    .await
                    .map_err(|_| PlexLinkError::Store)?;
                let info = ClientInfo {
                    client_identifier: client_identifier(&instance),
                    product: "Cinema".into(),
                    version: env!("CARGO_PKG_VERSION").into(),
                    platform: std::env::consts::OS.into(),
                    device_name: "Cinema".into(),
                };
                PlexTvClient::new(info, &self.base)
                    .map(Arc::new)
                    .map_err(|_| PlexLinkError::Unreachable)
            })
            .await
            .cloned()
    }

    /// Start (or restart) a link for `user_id` and return the code to show.
    pub async fn link_start(
        self: &Arc<Self>,
        user_id: i64,
    ) -> Result<PendingPlexLink, PlexLinkError> {
        let _gate = self.start_gate.lock().await;
        {
            let attempts = self.attempts.lock().await;
            if let Some(previous) = attempts.get(&user_id) {
                if previous.started.elapsed() < self.start_spacing {
                    return Err(PlexLinkError::TooSoon);
                }
            }
            let live = attempts
                .iter()
                .filter(|(user, a)| **user != user_id && a.pending.error.is_none())
                .count();
            if live >= MAX_PENDING {
                return Err(PlexLinkError::Busy);
            }
        }
        let client = self.client().await?;
        let pin = client
            .create_pin()
            .await
            .map_err(|_| PlexLinkError::Unreachable)?;
        let life = Duration::from_secs(u64::try_from(pin.expires_in).unwrap_or(0))
            .clamp(self.poll_every, MAX_PIN_LIFE);
        let pending = PendingPlexLink {
            code: pin.code.clone(),
            expires_at_ms: now_ms().saturating_add(i64::try_from(life.as_millis()).unwrap_or(0)),
            error: None,
        };
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let manager = Arc::clone(self);
        // Spawn under the attempts lock: the poller's `finish` takes the same
        // lock, so it always finds this attempt recorded. Replacing an older
        // attempt drops it, which aborts its poller.
        let mut attempts = self.attempts.lock().await;
        let task = tokio::spawn(async move {
            let outcome = manager.poll(&client, user_id, pin.id, life).await;
            manager.finish(user_id, generation, outcome).await;
        });
        attempts.insert(
            user_id,
            Attempt {
                pending: pending.clone(),
                generation,
                started: Instant::now(),
                task: Some(task),
            },
        );
        Ok(pending)
    }

    /// Poll until linked, expired or out of time; save a linked account.
    async fn poll(
        &self,
        client: &PlexTvClient,
        user_id: i64,
        pin: i64,
        life: Duration,
    ) -> Result<(), String> {
        let deadline = Instant::now() + life;
        loop {
            tokio::time::sleep(self.poll_every).await;
            if Instant::now() > deadline {
                return Err("the code expired before it was entered".into());
            }
            match client.poll_pin(pin).await {
                Ok(PinState::Pending) => {}
                Ok(PinState::Linked(token)) => return self.save(client, user_id, token).await,
                Err(TvError::PinExpired) => {
                    return Err("the code expired before it was entered".into())
                }
                Err(error) => tracing::warn!("plex: link poll failed: {error}"),
            }
        }
    }

    async fn save(
        &self,
        client: &PlexTvClient,
        user_id: i64,
        token: PlexToken,
    ) -> Result<(), String> {
        let account = client
            .account(&token)
            .await
            .map_err(|_| "plex.tv did not confirm the account".to_owned())?;
        let sealed = self
            .key
            .seal_plex(
                PlexSecret::Account {
                    user_id,
                    account_uuid: &account.uuid,
                },
                token.expose(),
            )
            .map_err(|_| "securing the link failed".to_owned())?;
        let now = now_ms();
        self.store
            .put_plex_account(&PlexAccountLink {
                user_id,
                account_uuid: account.uuid,
                username: account.username,
                token: sealed,
                linked_at_ms: now,
                last_checked_at_ms: now,
                last_error: None,
            })
            .await
            .map_err(|_| "saving the link failed".to_owned())?;
        tracing::info!("plex: linked user {user_id}");
        Ok(())
    }

    async fn finish(&self, user_id: i64, generation: u64, outcome: Result<(), String>) {
        let mut attempts = self.attempts.lock().await;
        let Some(attempt) = attempts.get_mut(&user_id) else {
            return;
        };
        if attempt.generation != generation {
            return;
        }
        // The task is finishing on its own; do not abort it from Drop.
        attempt.task = None;
        match outcome {
            Ok(()) => {
                attempts.remove(&user_id);
            }
            Err(why) => {
                tracing::warn!("plex: link failed: {why}");
                attempt.pending.error = Some(why);
            }
        }
    }

    /// Unlink (T4b order): forget any link in progress, then delete the
    /// row only if it is still the link that was read. Activation and
    /// renewal of every session under that link are refused from this
    /// commit on, on every node. Returns the removed link: the caller ends
    /// the sessions it played, then signs this server out with it
    /// ([`PlexAccountManager::sign_out`]), so each stop still held a token
    /// Plex accepted. `None` when there was no link, or when a concurrent
    /// re-link replaced it first (that link stays, and nothing is ended).
    pub async fn unlink(&self, user_id: i64) -> Result<Option<PlexAccountLink>, PlexLinkError> {
        self.attempts.lock().await.remove(&user_id);
        self.evict(user_id);
        let Some(link) = self
            .store
            .get_plex_account(user_id)
            .await
            .map_err(|_| PlexLinkError::Store)?
        else {
            return Ok(None);
        };
        let removed = self
            .store
            .delete_plex_account_if_current(user_id, &link.token)
            .await
            .map_err(|_| PlexLinkError::Store)?;
        // Again after the delete: a Start between the first eviction and
        // the delete could have cached the removed link's server token.
        // (The cache is keyed by the sealed link, so a later re-link never
        // reuses it either way.)
        self.evict(user_id);
        Ok(removed.then_some(link))
    }

    /// Sign this server out of a removed link's account, best effort.
    pub async fn sign_out(&self, link: &PlexAccountLink) {
        if let (Ok(client), Ok(token)) = (self.client().await, link.reveal_token(&self.key)) {
            if let Some(token) = PlexToken::new(token.expose()) {
                if let Err(error) = client.sign_out(&token).await {
                    tracing::warn!("plex: sign-out on unlink failed: {error}");
                }
            }
        }
    }

    /// After a user is deleted (their link went with them), stop any link in
    /// progress and sign this server out of the account they had linked,
    /// best effort, using the link read before the delete.
    pub async fn forget_deleted_user(&self, user_id: i64, removed: Option<PlexAccountLink>) {
        self.attempts.lock().await.remove(&user_id);
        self.evict(user_id);
        let Some(link) = removed else {
            return;
        };
        if let (Ok(client), Ok(token)) = (self.client().await, link.reveal_token(&self.key)) {
            if let Some(token) = PlexToken::new(token.expose()) {
                if let Err(error) = client.sign_out(&token).await {
                    tracing::warn!("plex: sign-out after user deletion failed: {error}");
                }
            }
        }
    }

    /// The Plex servers the user's linked account can see, each with its
    /// per-server token (plex.tv resources). `None` when not linked.
    pub async fn servers(
        &self,
        user_id: i64,
    ) -> Result<Option<Vec<plurx_plex::Resource>>, PlexServersError> {
        let Some(link) = self
            .store
            .get_plex_account(user_id)
            .await
            .map_err(|_| PlexServersError::Store)?
        else {
            return Ok(None);
        };
        let token = link
            .reveal_token(&self.key)
            .ok()
            .and_then(|t| PlexToken::new(t.expose()))
            .ok_or(PlexServersError::Store)?;
        let client = self
            .client()
            .await
            .map_err(|_| PlexServersError::Unreachable)?;
        match client.servers(&token).await {
            Ok(servers) => Ok(Some(servers)),
            Err(TvError::Unauthorized) => Err(PlexServersError::Rejected),
            Err(error) => {
                tracing::warn!("plex: listing servers failed: {error}");
                Err(PlexServersError::Unreachable)
            }
        }
    }

    /// Where `user_id`'s own link stands for the server `client_identifier`
    /// (T4b, design §2.1). The plex.tv resources answer is reused for
    /// [`RESOURCES_TTL`] (an unreachable plex.tv for [`UNREACHABLE_TTL`]),
    /// per user and per link, one request per user at a time, each bounded
    /// by [`RESOURCES_TIMEOUT`]. The flag says whether plex.tv was asked
    /// now: a freshly fetched token that the server rejects is final, a
    /// reused one is fetched once more ([`PlexAccountManager::evict`]).
    ///
    /// A plex.tv 401 records `last_error = "token_rejected"` on the link it
    /// read (only that link, never a newer one) and answers
    /// [`PlexServersError::Rejected`]: the viewer relinks.
    pub async fn server_access(
        &self,
        user_id: i64,
        client_identifier: &str,
    ) -> Result<(ServerAccess, bool), PlexServersError> {
        self.server_access_as(user_id, client_identifier, true)
            .await
    }

    /// [`PlexAccountManager::server_access`] for a best-effort read that
    /// must leave nothing behind (T4d's resume fallback): a plex.tv 401 is
    /// answered as [`PlexServersError::Rejected`] and kept for the usual
    /// TTL, so quiet asks reuse it, but it records no `last_error` on the
    /// link; the next Start or browse asks plex.tv itself and records it.
    pub async fn server_access_quietly(
        &self,
        user_id: i64,
        client_identifier: &str,
    ) -> Result<(ServerAccess, bool), PlexServersError> {
        self.server_access_as(user_id, client_identifier, false)
            .await
    }

    async fn server_access_as(
        &self,
        user_id: i64,
        client_identifier: &str,
        record: bool,
    ) -> Result<(ServerAccess, bool), PlexServersError> {
        let Some(link) = self
            .store
            .get_plex_account(user_id)
            .await
            .map_err(|_| PlexServersError::Store)?
        else {
            return Ok((ServerAccess::NotLinked, false));
        };
        let slot = Arc::clone(
            self.resources
                .lock()
                .expect("plex resources")
                .entry(user_id)
                .or_default(),
        );
        let mut cached = slot.lock().await;
        let sealed = link.token.as_stored();
        // A refusal only a quiet ask read is not this ask's to reuse when
        // it records: it reads plex.tv again and records what it says.
        let fresh = !cached
            .as_ref()
            .is_some_and(|c| c.current(&link, Instant::now()) && !(record && c.unrecorded));
        if fresh {
            let answer = self.fetch_resources(&link, record).await;
            *cached = Some(CachedResources {
                sealed: sealed.to_owned(),
                account_uuid: link.account_uuid.clone(),
                read_at: Instant::now(),
                unrecorded: !record && matches!(answer, Err(CachedFailure::Rejected)),
                answer,
            });
        }
        let cached = cached.as_ref().expect("just read");
        let resources = match &cached.answer {
            Ok(resources) => resources,
            Err(CachedFailure::Rejected) => return Err(PlexServersError::Rejected),
            Err(CachedFailure::Unreachable) => return Err(PlexServersError::Unreachable),
        };
        let access = resources
            .iter()
            .find(|r| r.client_identifier == client_identifier && r.is_server())
            .and_then(|r| r.access_token.clone())
            .map_or(ServerAccess::NotListed, |token| ServerAccess::Listed {
                account_uuid: cached.account_uuid.clone(),
                token,
            });
        Ok((access, fresh))
    }

    /// One plex.tv resources request for `link`, counted by outcome; a
    /// refusal is recorded on the link when `record` says so.
    async fn fetch_resources(
        &self,
        link: &PlexAccountLink,
        record: bool,
    ) -> Result<Vec<plurx_plex::Resource>, CachedFailure> {
        let outcome = async {
            let token = link
                .reveal_token(&self.key)
                .ok()
                .and_then(|t| PlexToken::new(t.expose()))
                .ok_or(CachedFailure::Unreachable)?;
            let client = self
                .client()
                .await
                .map_err(|_| CachedFailure::Unreachable)?;
            match tokio::time::timeout(self.resources_timeout, client.servers(&token)).await {
                Ok(Ok(servers)) => Ok(servers),
                Ok(Err(TvError::Unauthorized)) => Err(CachedFailure::Rejected),
                Ok(Err(error)) => {
                    tracing::warn!("plex: listing a viewer's servers failed: {error}");
                    Err(CachedFailure::Unreachable)
                }
                Err(_) => {
                    tracing::warn!("plex: listing a viewer's servers timed out");
                    Err(CachedFailure::Unreachable)
                }
            }
        }
        .await;
        if record && matches!(outcome, Err(CachedFailure::Rejected)) {
            // Only plex.tv's own refusal marks the link; the settings card
            // then asks the viewer to link again.
            if let Err(error) = self
                .store
                .set_plex_account_check(link.user_id, &link.token, now_ms(), Some("token_rejected"))
                .await
            {
                tracing::warn!("plex: could not record a rejected link: {error}");
            }
        }
        outcome
    }

    /// Forget `user_id`'s resources answer: on unlink, on user delete, and
    /// when the server rejected a token it listed.
    pub fn evict(&self, user_id: i64) {
        self.resources
            .lock()
            .expect("plex resources")
            .remove(&user_id);
    }

    pub async fn status(&self, user_id: i64) -> Result<PlexAccountStatus, PlexLinkError> {
        let linked = self
            .store
            .get_plex_account(user_id)
            .await
            .map_err(|_| PlexLinkError::Store)?
            .map(|link| LinkedPlexAccount {
                username: link.username,
                linked_at_ms: link.linked_at_ms,
                last_checked_at_ms: link.last_checked_at_ms,
                last_error: link.last_error,
            });
        let pending = self
            .attempts
            .lock()
            .await
            .get(&user_id)
            .map(|a| a.pending.clone());
        Ok(PlexAccountStatus { linked, pending })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{delete, get, post};
    use plurx_core::store::SqliteStore;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const TICK: Duration = Duration::from_millis(10);
    const SPACING: Duration = Duration::from_millis(200);

    #[derive(Clone, Default)]
    struct Fake {
        linked: Arc<AtomicBool>,
        expired: Arc<AtomicBool>,
        signouts: Arc<AtomicUsize>,
        pins: Arc<AtomicUsize>,
        /// plex.tv `resources`: how often it was asked, whether it refuses
        /// the link (401) or is down (500), and a gate a test holds.
        resources: Arc<AtomicUsize>,
        rejected: Arc<AtomicBool>,
        down: Arc<AtomicBool>,
        gate: Arc<Mutex<()>>,
    }

    fn json(body: &str) -> Response {
        ([("content-type", "application/json")], body.to_owned()).into_response()
    }

    async fn serve(fake: Fake) -> String {
        let app = axum::Router::new()
            .route(
                "/api/v2/pins",
                post(|State(f): State<Fake>| async move {
                    f.pins.fetch_add(1, Ordering::SeqCst);
                    json(r#"{"id":7,"code":"WXYZ","expiresIn":900}"#)
                }),
            )
            .route(
                "/api/v2/pins/{id}",
                get(|State(f): State<Fake>, Path(id): Path<i64>| async move {
                    if id != 7 || f.expired.load(Ordering::SeqCst) {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    if f.linked.load(Ordering::SeqCst) {
                        json(r#"{"id":7,"authToken":"account-token"}"#)
                    } else {
                        json(r#"{"id":7,"authToken":null}"#)
                    }
                }),
            )
            .route(
                "/api/v2/user",
                get(|h: HeaderMap| async move {
                    match h.get("x-plex-token").and_then(|v| v.to_str().ok()) {
                        Some("account-token") => json(
                            r#"{"id":1,"uuid":"acct-uuid","username":"plex-person","authToken":"account-token"}"#,
                        ),
                        _ => StatusCode::UNAUTHORIZED.into_response(),
                    }
                }),
            )
            .route(
                "/api/v2/resources",
                get(|State(f): State<Fake>| async move {
                    let gate = Arc::clone(&f.gate);
                    let _open = gate.lock().await;
                    f.resources.fetch_add(1, Ordering::SeqCst);
                    if f.rejected.load(Ordering::SeqCst) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    if f.down.load(Ordering::SeqCst) {
                        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                    json(r#"[{"name":"Home","clientIdentifier":"server-1","provides":"server","owned":false,"accessToken":"viewer-server-token"}]"#)
                }),
            )
            .route(
                "/api/v2/users/signout",
                delete(|State(f): State<Fake>| async move {
                    f.signouts.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }),
            )
            .with_state(fake);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    async fn manager(fake: Fake) -> (Arc<PlexAccountManager>, Arc<dyn Store>, i64) {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let user = store
            .create_user("viewer", "hash", false)
            .await
            .expect("user");
        let key = Arc::new(CredentialKey::generate());
        let base = serve(fake).await;
        let mgr =
            PlexAccountManager::new(Arc::clone(&store), key, base).with_timings(TICK, SPACING);
        (Arc::new(mgr), store, user.id)
    }

    async fn eventually<F, Fut>(mut check: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..300 {
            if check().await {
                return;
            }
            tokio::time::sleep(TICK).await;
        }
        panic!("condition never held");
    }

    #[tokio::test]
    async fn link_poll_save_and_unlink() {
        let fake = Fake::default();
        let (mgr, store, user) = manager(fake.clone()).await;
        let pending = mgr.link_start(user).await.expect("start");
        assert_eq!(pending.code, "WXYZ");
        assert_eq!(
            mgr.status(user).await.expect("status").pending,
            Some(pending)
        );

        tokio::time::sleep(TICK * 5).await;
        assert!(store.get_plex_account(user).await.expect("get").is_none());

        fake.linked.store(true, Ordering::SeqCst);
        eventually(|| {
            let store = Arc::clone(&store);
            async move { store.get_plex_account(user).await.expect("get").is_some() }
        })
        .await;
        let row = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("linked");
        assert_eq!(
            (row.account_uuid.as_str(), row.username.as_str()),
            ("acct-uuid", "plex-person")
        );
        assert!(
            !row.token.as_stored().contains("account-token"),
            "sealed at rest"
        );
        eventually(|| {
            let mgr = Arc::clone(&mgr);
            async move { mgr.status(user).await.expect("status").pending.is_none() }
        })
        .await;
        let status = mgr.status(user).await.expect("status");
        assert_eq!(status.linked.expect("linked").username, "plex-person");
        let opened = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("row")
            .reveal_token(&mgr.key)
            .expect("opens for its owner");
        assert_eq!(opened.expose(), "account-token");

        let removed = mgr.unlink(user).await.expect("unlink").expect("removed");
        assert!(store.get_plex_account(user).await.expect("get").is_none());
        // The row goes first; this server signs out only when asked to,
        // once the link's sessions have stopped.
        assert_eq!(fake.signouts.load(Ordering::SeqCst), 0);
        mgr.sign_out(&removed).await;
        assert_eq!(fake.signouts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn restarts_are_spaced_and_the_server_caps_pending_links() {
        let (mgr, store, user) = manager(Fake::default()).await;
        mgr.link_start(user).await.expect("start");
        assert_eq!(mgr.link_start(user).await, Err(PlexLinkError::TooSoon));
        tokio::time::sleep(SPACING).await;
        mgr.link_start(user).await.expect("restart after spacing");

        for n in 0..MAX_PENDING {
            let other = store
                .create_user(&format!("other-{n}"), "hash", false)
                .await
                .expect("user");
            let outcome = mgr.link_start(other.id).await;
            if n + 1 < MAX_PENDING {
                outcome.expect("under the cap");
            } else {
                assert_eq!(outcome, Err(PlexLinkError::Busy));
            }
        }
    }

    #[tokio::test]
    async fn simultaneous_starts_for_one_user_make_one_link() {
        let fake = Fake::default();
        let (mgr, _, user) = manager(fake.clone()).await;
        let (a, b) = tokio::join!(mgr.link_start(user), mgr.link_start(user));
        let outcomes = [a, b];
        assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
        assert!(outcomes.contains(&Err(PlexLinkError::TooSoon)));
        assert_eq!(
            fake.pins.load(Ordering::SeqCst),
            1,
            "one PIN asked of plex.tv"
        );
    }

    #[tokio::test]
    async fn an_expired_code_reports_why() {
        let fake = Fake::default();
        let (mgr, _, user) = manager(fake.clone()).await;
        mgr.link_start(user).await.expect("start");
        fake.expired.store(true, Ordering::SeqCst);
        eventually(|| {
            let mgr = Arc::clone(&mgr);
            async move {
                mgr.status(user)
                    .await
                    .expect("status")
                    .pending
                    .and_then(|p| p.error)
                    == Some("the code expired before it was entered".to_owned())
            }
        })
        .await;
    }

    async fn linked(mgr: &PlexAccountManager, store: &Arc<dyn Store>, user: i64) {
        store
            .put_plex_account(&PlexAccountLink {
                user_id: user,
                account_uuid: "acct-uuid".into(),
                username: "plex-person".into(),
                token: mgr
                    .key
                    .seal_plex(
                        PlexSecret::Account {
                            user_id: user,
                            account_uuid: "acct-uuid",
                        },
                        "account-token",
                    )
                    .expect("seal"),
                linked_at_ms: 1,
                last_checked_at_ms: 1,
                last_error: None,
            })
            .await
            .expect("link");
    }

    /// T4b: a viewer's resources are read once per user and reused, with
    /// concurrent asks waiting on one plex.tv request; eviction and a new
    /// link read them again. A refusal marks the link it read; an
    /// unreachable plex.tv is retried after a short while, not for a minute.
    #[tokio::test]
    async fn a_viewers_resources_are_read_once_shared_and_reread_when_evicted() {
        let fake = Fake::default();
        let (mgr, store, user) = manager(fake.clone()).await;
        assert!(matches!(
            mgr.server_access(user, "server-1").await.expect("unlinked"),
            (ServerAccess::NotLinked, false)
        ));
        assert_eq!(fake.resources.load(Ordering::SeqCst), 0);
        linked(&mgr, &store, user).await;

        // Single flight: two asks while plex.tv has not answered, one request.
        let held = fake.gate.lock().await;
        let (a, b) = tokio::join!(mgr.server_access(user, "server-1"), async {
            drop(held);
            mgr.server_access(user, "server-2").await
        });
        assert_eq!(fake.resources.load(Ordering::SeqCst), 1);
        let (a, a_fresh) = a.expect("listed");
        let (b, b_fresh) = b.expect("not listed");
        assert!(a_fresh != b_fresh, "one fetched, the other reused it");
        match a {
            ServerAccess::Listed {
                account_uuid,
                token,
            } => {
                assert_eq!(account_uuid, "acct-uuid");
                assert_eq!(token.expose(), "viewer-server-token");
            }
            _ => panic!("server-1 is listed"),
        }
        assert!(matches!(b, ServerAccess::NotListed));
        mgr.server_access(user, "server-1").await.expect("cached");
        assert_eq!(fake.resources.load(Ordering::SeqCst), 1);
        mgr.evict(user);
        assert!(mgr.server_access(user, "server-1").await.expect("again").1);
        assert_eq!(fake.resources.load(Ordering::SeqCst), 2);

        // Down: an unavailable answer, nothing recorded on the link.
        mgr.evict(user);
        fake.down.store(true, Ordering::SeqCst);
        assert!(matches!(
            mgr.server_access(user, "server-1").await,
            Err(PlexServersError::Unreachable)
        ));
        let row = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(row.last_error, None);
        fake.down.store(false, Ordering::SeqCst);

        // Refused: the link it read records why, and the viewer relinks.
        mgr.evict(user);
        fake.rejected.store(true, Ordering::SeqCst);
        assert!(matches!(
            mgr.server_access(user, "server-1").await,
            Err(PlexServersError::Rejected)
        ));
        let row = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(row.last_error.as_deref(), Some("token_rejected"));
        // A new link is read afresh, whatever was remembered for the old one.
        fake.rejected.store(false, Ordering::SeqCst);
        linked(&mgr, &store, user).await;
        let asked = fake.resources.load(Ordering::SeqCst);
        assert!(matches!(
            mgr.server_access(user, "server-1")
                .await
                .expect("relinked")
                .0,
            ServerAccess::Listed { .. }
        ));
        assert_eq!(fake.resources.load(Ordering::SeqCst), asked + 1);
        // Counted where plurx-plex sends every request (T5 metrics).
        assert!(plurx_plex::metrics::requests()
            .iter()
            .any(|(e, o, n)| *e == "tv_resources" && *o == "unauthorized" && *n > 0));
    }

    /// T4d: the resume fallback's quiet ask records nothing. A plex.tv
    /// refusal is answered and kept for quiet asks, but never marks the
    /// link: the next ordinary ask reads plex.tv again and records it, and
    /// is then reused as usual. A listed answer is shared either way.
    #[tokio::test]
    async fn a_quiet_ask_records_no_refusal_and_a_recording_ask_reads_it_again() {
        let fake = Fake::default();
        let (mgr, store, user) = manager(fake.clone()).await;
        linked(&mgr, &store, user).await;
        fake.rejected.store(true, Ordering::SeqCst);
        assert!(matches!(
            mgr.server_access_quietly(user, "server-1").await,
            Err(PlexServersError::Rejected)
        ));
        let row = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(row.last_error, None);
        assert_eq!(fake.resources.load(Ordering::SeqCst), 1);
        // Another quiet ask reuses the kept refusal.
        assert!(matches!(
            mgr.server_access_quietly(user, "server-1").await,
            Err(PlexServersError::Rejected)
        ));
        assert_eq!(fake.resources.load(Ordering::SeqCst), 1);
        assert!(matches!(
            mgr.server_access(user, "server-1").await,
            Err(PlexServersError::Rejected)
        ));
        assert_eq!(fake.resources.load(Ordering::SeqCst), 2);
        // Recorded now, so reused by every ask.
        assert!(matches!(
            mgr.server_access(user, "server-1").await,
            Err(PlexServersError::Rejected)
        ));
        assert_eq!(fake.resources.load(Ordering::SeqCst), 2);
        let row = store
            .get_plex_account(user)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(row.last_error.as_deref(), Some("token_rejected"));

        fake.rejected.store(false, Ordering::SeqCst);
        mgr.evict(user);
        assert!(matches!(
            mgr.server_access_quietly(user, "server-1")
                .await
                .expect("listed")
                .0,
            ServerAccess::Listed { .. }
        ));
        mgr.server_access(user, "server-1").await.expect("cached");
        assert_eq!(fake.resources.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn client_identifier_is_stable_and_one_way() {
        let a = client_identifier("instance-1");
        assert_eq!(a, client_identifier("instance-1"));
        assert_ne!(a, client_identifier("instance-2"));
        assert!(!a.contains("instance-1"));
        assert_eq!(a.len(), "cinema-".len() + 32);
    }
}

/// Why a viewer's own Plex account cannot read a shared server's
/// catalogue. Carried by [`crate::sharing_client::PeerError::ViewerAccount`].
/// plurxd-http's `ViewerAccountAnswer` maps it to the decision's and Start's
/// codes: all 409 but plex.tv being unreachable, never 401/403 (A-C7792419).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerAccountRefusal {
    /// No link, or a link whose resources do not list the server.
    LinkRequired,
    /// plex.tv rejected the viewer's link (review-t5 decision 3).
    RelinkRequired,
    /// The server rejected the viewer's server token just fetched from
    /// plex.tv, which still lists the server (amendment 5).
    TokenRejected,
    /// plex.tv could not be asked.
    Unavailable,
}

impl ViewerAccountRefusal {
    /// The closed word a log line names it by.
    pub fn reason(self) -> &'static str {
        match self {
            ViewerAccountRefusal::LinkRequired => "viewer_link_required",
            ViewerAccountRefusal::RelinkRequired => "viewer_relink_required",
            ViewerAccountRefusal::TokenRejected => "viewer_token_rejected",
            ViewerAccountRefusal::Unavailable => "viewer_account_unavailable",
        }
    }
}

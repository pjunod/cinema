//! Linking a Cinema user to their own Plex account (plan §4.2).
//!
//! One instance on [`crate::state::AppState`]. A link is a plex.tv PIN the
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
pub(crate) fn client_identifier(instance_id: &str) -> String {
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
        }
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

    /// Unlink: sign this server out of the account (best effort) and delete
    /// the row only if it is still the link that was read.
    pub async fn unlink(&self, user_id: i64) -> Result<(), PlexLinkError> {
        self.attempts.lock().await.remove(&user_id);
        let Some(link) = self
            .store
            .get_plex_account(user_id)
            .await
            .map_err(|_| PlexLinkError::Store)?
        else {
            return Ok(());
        };
        if let (Ok(client), Ok(token)) = (self.client().await, link.reveal_token(&self.key)) {
            if let Some(token) = PlexToken::new(token.expose()) {
                if let Err(error) = client.sign_out(&token).await {
                    tracing::warn!("plex: sign-out on unlink failed: {error}");
                }
            }
        }
        self.store
            .delete_plex_account_if_current(user_id, &link.token)
            .await
            .map_err(|_| PlexLinkError::Store)?;
        Ok(())
    }

    /// After a user is deleted (their link went with them), stop any link in
    /// progress and sign this server out of the account they had linked,
    /// best effort, using the link read before the delete.
    pub async fn forget_deleted_user(&self, user_id: i64, removed: Option<PlexAccountLink>) {
        self.attempts.lock().await.remove(&user_id);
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

        mgr.unlink(user).await.expect("unlink");
        assert!(store.get_plex_account(user).await.expect("get").is_none());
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

    #[test]
    fn client_identifier_is_stable_and_one_way() {
        let a = client_identifier("instance-1");
        assert_eq!(a, client_identifier("instance-1"));
        assert_ne!(a, client_identifier("instance-2"));
        assert!(!a.contains("instance-1"));
        assert_eq!(a.len(), "cinema-".len() + 32);
    }
}

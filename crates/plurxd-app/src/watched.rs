//! Pushing watch state to Curator (master plan §11.1).
//!
//! The only thing plurx tells another application to do. Everything else in
//! the integration is inbound, or a read; this is a push, and pushes are
//! where the interesting failure lives: the moment worth reporting is often
//! the moment the far side is restarting, and there is no caller waiting to
//! retry on our behalf. So the queue is a table (`watched_outbox`), and the
//! backoff is a column.
//!
//! **Off by default, and per-user by decision.** The plan's sketch was an
//! aggregate any-user signal with no usernames; Paul chose per-user, because
//! that is the only shape that can later mean "everyone who could has
//! watched it". The cost is real — viewing history is personal, and this
//! copies it into an application with no other reason to hold it — so
//! nothing is enqueued unless an admin turned `monarr.watched_sync` on, and
//! the settings page says in as many words what it sends.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use plurx_core::cluster::coordination::{ClusterJobAuthority, StoreCoordinator};
use plurx_core::domain::ItemKind;
use plurx_core::store::watched_drain::{TickOutcome, WatchedDrain, BASE_TICK};
use plurx_core::store::{keys, OutboxEntry, Store};
use plurxd_base::job_lease::{self, acquire_cluster_job_with_policy, ActiveJobLease};
use plurxd_playback::playback_control::unix_ms;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// The drain's cluster-wide singleton lease (K-03 M2). One node drains a
/// cluster-wide outbox; the replicated claim still admits one claimant per
/// row if two ever briefly both believe they own it.
pub(crate) const OUTBOX_LEASE: &str = "watched:outbox";

/// Attempt schedule. Long enough to ride out a Curator restart, short enough
/// that a genuinely dead one is marked failed while somebody could still act
/// on it. Same shape as Curator's own delivery queue, deliberately: two
/// applications retrying on wildly different clocks is a thing nobody can
/// reason about at 1 a.m.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

/// How many to drain per tick. A backlog clears over several passes rather
/// than opening fifty connections to a Curator that has just come back up and
/// is, by definition, least able to take them.
const BATCH: i64 = 20;

/// What Curator receives. Field names are the contract (master plan §11.1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchedEvent {
    /// Always `"watched"` today; present so Curator's webhook can grow other
    /// events without a second route.
    pub event: String,
    /// `movie` | `episode`.
    pub kind: String,
    /// For an episode this is the SHOW's id — an episode's own id is not
    /// what identifies the series it belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
    /// Unix seconds.
    pub watched_at: i64,
    /// Who watched it. Per the §11.1 decision; the reason this whole feature
    /// is opt-in.
    pub user: String,
}

/// How the drain holds its singleton lease. Production uses the ordinary
/// cluster-job TTL and heartbeat; tests shorten them to exercise failover.
#[derive(Clone, Copy, Debug)]
pub struct WatchedLeasePolicy {
    pub(crate) ttl: Duration,
    pub(crate) heartbeat: Duration,
    /// How often a node that does not own the drain looks again. Its look is
    /// a local read of the lease row; only an absent or visibly expired
    /// lease is worth an `acquire_lease` proposal. Worst-case failover after
    /// an owner dies is TTL + retry + apply lag, about 105 s, against a
    /// 5/30/120 s delivery retry ladder.
    pub(crate) retry: Duration,
}

impl WatchedLeasePolicy {
    pub const PRODUCTION: Self = Self {
        ttl: job_lease::JOB_LEASE_TTL,
        heartbeat: job_lease::JOB_LEASE_HEARTBEAT,
        retry: Duration::from_secs(15),
    };
}

/// Who may drain: the committed-voter gate, the lease coordinator for this
/// node, and the lease timing.
pub struct DrainAuthority {
    pub coordinator: StoreCoordinator,
    pub authority: Arc<dyn ClusterJobAuthority>,
    pub policy: WatchedLeasePolicy,
}

/// `plurx_watched_outbox_ticks_total{outcome}`: why each drain pass did or
/// did not ask the authority. Five fixed values.
static TICKS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub fn prometheus() -> String {
    let mut out = String::from(
        "# HELP plurx_watched_outbox_ticks_total Watched-outbox drain passes by outcome.\n\
         # TYPE plurx_watched_outbox_ticks_total counter\n",
    );
    for outcome in TickOutcome::ALL {
        out.push_str(&format!(
            "plurx_watched_outbox_ticks_total{{outcome=\"{}\"}} {}\n",
            outcome.as_str(),
            TICKS[outcome.index()].load(Ordering::Relaxed)
        ));
    }
    out
}

/// Builds and delivers watched notifications.
pub struct WatchedNotifier {
    store: Arc<dyn Store>,
    /// A row was enqueued on this node: claim on the next pass.
    wake: Notify,
    /// The Curator URL or key was written on this node: re-read them now.
    settings: Notify,
    /// This notifier's own share of [`TICKS`], so a test can tell two
    /// drains over one store apart.
    outcomes: [AtomicU64; 5],
    /// `acquire_lease` proposals this notifier has made for the drain lease.
    lease_acquires: AtomicU64,
}

impl WatchedNotifier {
    pub fn new(store: Arc<dyn Store>) -> Arc<Self> {
        Arc::new(Self {
            store,
            wake: Notify::new(),
            settings: Notify::new(),
            outcomes: [const { AtomicU64::new(0) }; 5],
            lease_acquires: AtomicU64::new(0),
        })
    }

    fn record_tick(&self, outcome: TickOutcome) {
        TICKS[outcome.index()].fetch_add(1, Ordering::Relaxed);
        self.outcomes[outcome.index()].fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn outcome_count(&self, outcome: TickOutcome) -> u64 {
        self.outcomes[outcome.index()].load(Ordering::Relaxed)
    }

    /// The settings route wrote the Curator URL or key on this node. A write
    /// on another node is seen within the drain's 60 s settings refresh.
    pub fn settings_changed(&self) {
        self.settings.notify_one();
    }

    /// Queue a watched notification for one item, if the feature is on.
    ///
    /// Deliberately swallowing its own errors: this is called from the
    /// playback path, and a Curator that is unreachable — or a settings read
    /// that failed — must never make marking something watched fail. The
    /// worst outcome here is a notification that does not happen.
    pub async fn on_watched(self: &Arc<Self>, user_id: i64, item_id: i64) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(e) = me.enqueue(user_id, item_id).await {
                tracing::warn!(
                    target: "plurxd::integrate",
                    item = item_id, error = %e,
                    "could not queue a watched notification"
                );
            }
        });
    }

    async fn enqueue(&self, user_id: i64, item_id: i64) -> Result<(), String> {
        if !self.enabled().await {
            return Ok(());
        }
        let Some(event) = self.build(user_id, item_id).await? else {
            return Ok(());
        };
        let payload = serde_json::to_string(&event).map_err(|e| e.to_string())?;
        self.store
            .enqueue_watched(&payload)
            .await
            .map_err(|e| e.to_string())?;
        self.wake.notify_one();
        tracing::info!(
            target: "plurxd::integrate",
            item = item_id, kind = %event.kind, user = %event.user,
            "queued a watched notification for monarr"
        );
        Ok(())
    }

    async fn enabled(&self) -> bool {
        let on = self
            .store
            .get_setting(keys::MONARR_WATCHED_SYNC)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        on == "1"
    }

    /// Assemble the event, or `None` when there is nothing Curator could act
    /// on.
    ///
    /// An item with no TMDB id is skipped rather than sent: Curator matches on
    /// ids, and a title alone would make it guess — which is the mistake this
    /// whole integration exists to stop, just pointed the other way.
    async fn build(&self, user_id: i64, item_id: i64) -> Result<Option<WatchedEvent>, String> {
        let store = self.store.as_ref();
        let Some(item) = store.get_item(item_id).await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let Some(user) = store.get_user(user_id).await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };

        let (kind, tmdb, imdb, season, episode) = match item.kind {
            ItemKind::Movie => ("movie", item.tmdb_id, item.imdb_id.clone(), None, None),
            ItemKind::Episode => {
                // Walk to the show: the ids that identify a series live on
                // the show row, never on the episode.
                let show = show_of(store, &item).await.map_err(|e| e.to_string())?;
                let (tmdb, imdb) = match show {
                    Some(s) => (s.tmdb_id, s.imdb_id.clone()),
                    None => (None, None),
                };
                (
                    "episode",
                    tmdb,
                    imdb,
                    item.season_number,
                    item.episode_number,
                )
            }
            // Shows, seasons, folders, photos: nothing Curator tracks.
            _ => return Ok(None),
        };
        if tmdb.is_none() && imdb.is_none() {
            tracing::debug!(
                target: "plurxd::integrate",
                item = item_id,
                "not notifying: the item has no ids, and Curator matches on ids"
            );
            return Ok(None);
        }
        Ok(Some(WatchedEvent {
            event: "watched".to_owned(),
            kind: kind.to_owned(),
            tmdb,
            imdb,
            season,
            episode,
            watched_at: now(),
            user: user.username,
        }))
    }

    /// Drain the replicated watched outbox (K-03 M1–M2).
    ///
    /// Gated per pass for the same reason as the Trakt sync: the outbox is
    /// cluster-wide state, and a node with no vote must not deliver from it.
    /// The check is live so a promotion needs no restart. Among the voters,
    /// only the holder of [`OUTBOX_LEASE`] drains, and it asks the authority
    /// only when [`WatchedDrain`] says a claim can find something — see that
    /// module for why the local hint it uses can never authorize a delivery.
    pub async fn run(self: Arc<Self>, drain_authority: DrainAuthority) {
        let mut drain = WatchedDrain::new();
        let mut owner: Option<ActiveJobLease> = None;
        let mut next_acquire = tokio::time::Instant::now();
        let mut delay = Duration::ZERO;
        loop {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = self.wake.notified() => drain.wake(),
                () = self.settings.notified() => drain.settings_changed(),
            }
            delay = self
                .tick(&mut drain, &mut owner, &mut next_acquire, &drain_authority)
                .await;
        }
    }

    /// One pass of the loop above; returns how long to wait before the next.
    async fn tick(
        &self,
        drain: &mut WatchedDrain,
        owner: &mut Option<ActiveJobLease>,
        next_acquire: &mut tokio::time::Instant,
        drain_authority: &DrainAuthority,
    ) -> Duration {
        if !drain_authority.authority.may_run_cluster_jobs().await {
            if let Some(held) = owner.take() {
                if let Err(error) = held.release().await {
                    tracing::debug!(target: "plurxd::integrate", %error, "releasing the watched-outbox lease");
                }
            }
            return BASE_TICK;
        }
        if owner
            .as_ref()
            .is_some_and(|held| held.loss_token().is_cancelled())
        {
            *owner = None;
        }
        let now = tokio::time::Instant::now();
        if owner.is_none() {
            if now < *next_acquire {
                self.record_tick(TickOutcome::NotOwner);
                return *next_acquire - now;
            }
            *next_acquire = now + drain_authority.policy.retry;
            match self.try_own(drain_authority).await {
                Some(held) => {
                    *owner = Some(held);
                    // A new owner trusts no hint until it has asked once.
                    *drain = WatchedDrain::new();
                }
                None => {
                    self.record_tick(TickOutcome::NotOwner);
                    tracing::debug!(target: "plurxd::integrate", "watched outbox: not_owner");
                    return drain_authority.policy.retry;
                }
            }
        }
        match drain.pass(self.store.as_ref(), now.into_std(), BATCH).await {
            Ok(pass) => {
                self.record_tick(pass.outcome);
                for entry in pass.rows {
                    self.attempt(entry, &pass.target.url, &pass.target.key)
                        .await;
                }
            }
            Err(e) => {
                tracing::warn!(target: "plurxd::integrate", error = %e, "reading the watched outbox");
            }
        }
        drain.delay()
    }

    /// Take the drain's lease if it is free. A lease row this node can see
    /// is live is not worth an `acquire_lease`, which is a Raft proposal even
    /// when it answers `Held`; the local read is a hint by the same rule as
    /// the outbox hint — a stale replica delays a successor, never grants.
    async fn try_own(&self, drain_authority: &DrainAuthority) -> Option<ActiveJobLease> {
        if let Ok(Some(expires_at_ms)) = self.store.lease_expiry_hint(OUTBOX_LEASE).await {
            if expires_at_ms > unix_ms() {
                return None;
            }
        }
        self.lease_acquires.fetch_add(1, Ordering::Relaxed);
        match acquire_cluster_job_with_policy(
            &drain_authority.coordinator,
            drain_authority.authority.as_ref(),
            OUTBOX_LEASE.to_owned(),
            drain_authority.policy.ttl,
            drain_authority.policy.heartbeat,
        )
        .await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::debug!(target: "plurxd::integrate", %error, "acquiring the watched-outbox lease");
                None
            }
        }
    }

    /// Claim and attempt every due row once, bypassing the tick policy. The
    /// delivery tests use it to exercise [`Self::attempt`] through the real
    /// claim.
    #[cfg(test)]
    async fn deliver_due(&self) {
        let due = self.store.due_watched(BATCH).await.expect("claim due rows");
        let (url, key) = self
            .store
            .get_setting_pair(keys::MONARR_URL, keys::MONARR_API_KEY)
            .await
            .expect("curator settings");
        let (url, key) = (url.unwrap_or_default(), key.unwrap_or_default());
        for entry in due {
            self.attempt(entry, &url, &key).await;
        }
    }

    async fn attempt(&self, mut entry: OutboxEntry, url: &str, key: &str) {
        let err = if url.is_empty() || key.is_empty() {
            // Unpaired while rows are waiting. Permanent: nothing about
            // trying again fixes a URL that was never set, and leaving rows
            // pending forever would make the outbox look busy.
            Some(("monarr is not configured".to_owned(), true))
        } else {
            match post(url, key, &entry.payload).await {
                Ok(()) => None,
                Err((msg, permanent)) => Some((msg, permanent)),
            }
        };

        entry.attempts += 1;
        match err {
            None => {
                entry.status = "ok".to_owned();
                entry.last_error.clear();
                entry.next_at = 0;
            }
            Some((msg, permanent)) if permanent || entry.attempts as usize > BACKOFF.len() => {
                entry.status = "failed".to_owned();
                entry.last_error = msg.clone();
                entry.next_at = 0;
                tracing::warn!(
                    target: "plurxd::integrate",
                    attempts = entry.attempts, error = %msg,
                    "giving up on a watched notification"
                );
            }
            Some((msg, _)) => {
                entry.status = "pending".to_owned();
                entry.last_error = msg;
                entry.next_at = now() + BACKOFF[entry.attempts as usize - 1].as_secs() as i64;
            }
        }
        if let Err(e) = self.store.settle_watched(&entry).await {
            tracing::warn!(target: "plurxd::integrate", error = %e, "recording a delivery outcome");
        }
    }
}

/// The completed form of what a person typed, or their input unchanged when
/// it cannot be completed honestly.
///
/// A bare `host.docker.internal` is what an operator reaches for, and it is
/// not a URL: reqwest rejects it as a relative address and reports "builder
/// error", which says nothing about what to change. So fill in what is
/// missing and let the settings screen show the result — a normalization you
/// can see is a normalization you can correct.
///
/// The rule that matters is the second half. A first version of this
/// string-matched on `://`, so `http:/monarr:7676` — one mistyped slash —
/// did not look like it had a scheme, was treated as a bare hostname, and
/// came back as `http://http:/monarr:7676:7676`. Turning a typo into nonsense
/// is worse than refusing it, because the person can no longer see what they
/// typed. Everything below is arranged so that cannot happen: repair only
/// what is unambiguous, parse to prove the result is real, and otherwise hand
/// the input straight back so the failure names *their* string.
pub fn normalize_monarr_url(raw: &str) -> String {
    const MONARR_DEFAULT_PORT: u16 = 7676;
    let typed = raw.trim();
    if typed.is_empty() {
        return String::new();
    }

    // `http:/host` — one slash. Unambiguous: a scheme followed by a single
    // slash has no other meaningful reading, and it is the commonest way to
    // mistype a URL. Note this runs on the untrimmed string, so `http://`
    // (scheme, nothing else) is NOT reshaped into something parseable —
    // trimming its slashes first would leave `http:` and invite exactly the
    // guesswork this function exists to avoid.
    let repaired = match typed.split_once(':') {
        Some((scheme, rest))
            if is_scheme(scheme) && rest.starts_with('/') && !rest.starts_with("//") =>
        {
            format!("{scheme}://{}", rest.trim_start_matches('/'))
        }
        _ => typed.to_owned(),
    };

    let had_scheme = repaired.contains("://");
    let candidate = if had_scheme {
        repaired
    } else if typed
        .split_once(':')
        .is_some_and(|(head, rest)| is_scheme(head) && (rest.is_empty() || rest.starts_with('/')))
    {
        // Looks like a scheme, and is followed by nothing that could be an
        // authority. Not ours to guess at. The `rest` test is what keeps
        // `Curator:9000` on the bare-host path — a colon followed by digits
        // is a port, not a scheme, however scheme-shaped the word before it.
        return typed.to_owned();
    } else {
        // A bare host, which is what an operator reaches for. Assume http,
        // and Curator's own default port when none was given — there is
        // nothing else it could sensibly mean.
        format!("http://{repaired}")
    };

    let Ok(mut url) = reqwest::Url::parse(&candidate) else {
        return typed.to_owned();
    };
    if url.host_str().unwrap_or_default().is_empty() {
        return typed.to_owned();
    }
    // Only fill in a port we invented, never one they chose, and never onto a
    // scheme they supplied — guessing :7676 onto an https URL behind a
    // reverse proxy would break a setup that was already correct.
    if url.port().is_none() && !had_scheme {
        let _ = url.set_port(Some(MONARR_DEFAULT_PORT));
    }
    url.as_str().trim_end_matches('/').to_owned()
}

/// RFC 3986 scheme shape: alpha, then alphanumerics and `+-.`.
fn is_scheme(s: &str) -> bool {
    !s.is_empty()
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// POST one event. `Err((message, permanent))` — permanent means retrying
/// cannot help, so the queue should stop rather than spend its schedule.
async fn post(url: &str, key: &str, payload: &str) -> Result<(), (String, bool)> {
    let url = normalize_monarr_url(url);
    let target = format!("{url}/api/v1/webhooks/plurx");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("plurx/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| (e.to_string(), true))?;
    let resp = client
        .post(&target)
        .header("X-Api-Key", key)
        .header("content-type", "application/json")
        .body(payload.to_owned())
        .send()
        .await
        .map_err(|e| {
            let mut cause: &dyn std::error::Error = &e;
            let mut deepest = cause.to_string();
            while let Some(next) = cause.source() {
                deepest = next.to_string();
                cause = next;
            }
            (format!("cannot reach Curator at {url}: {deepest}"), false)
        })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    // 401/403 is a key that will not grow rights; 404 is a Curator too old to
    // have the route; 400/422 is a payload it will reject just as firmly the
    // fourth time. 5xx is Curator having a moment.
    let permanent = status.is_client_error();
    Err((format!("monarr returned {status}"), permanent))
}

async fn show_of(
    store: &dyn Store,
    episode: &plurx_core::domain::Item,
) -> Result<Option<plurx_core::domain::Item>, plurx_core::error::StoreError> {
    let mut current = episode.clone();
    for _ in 0..4 {
        let Some(parent) = current.parent_id else {
            break;
        };
        match store.get_item(parent).await? {
            Some(p) => current = p,
            None => break,
        }
        if current.kind == ItemKind::Show {
            return Ok(Some(current));
        }
    }
    Ok(None)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post as post_route;
    use plurx_core::domain::{LibraryKind, MetadataPatch, NewItem, NewLibrary};
    use plurx_core::store::SqliteStore;
    use tokio::sync::Mutex;

    async fn serve_webhook(
        status: StatusCode,
        received: Arc<Mutex<Vec<(String, String)>>>,
    ) -> String {
        let app = axum::Router::new().route(
            "/api/v1/webhooks/plurx",
            post_route(move |headers: HeaderMap, body: String| {
                let received = Arc::clone(&received);
                async move {
                    received.lock().await.push((
                        headers
                            .get("X-Api-Key")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned(),
                        body,
                    ));
                    status
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind webhook fake");
        let addr = listener.local_addr().expect("webhook address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn drain_authority(
        store: &Arc<dyn Store>,
        node: &str,
        authority: Arc<dyn ClusterJobAuthority>,
        policy: WatchedLeasePolicy,
    ) -> DrainAuthority {
        DrainAuthority {
            coordinator: StoreCoordinator::new(Arc::clone(store), node).expect("coordinator"),
            authority,
            policy,
        }
    }

    async fn seeded_notifier() -> (Arc<dyn Store>, Arc<WatchedNotifier>, i64, i64) {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let user = store
            .create_user("viewer", "hash", false)
            .await
            .expect("user");
        let library = store
            .create_library(&NewLibrary {
                name: "Movies".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let movie = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Heat".into(),
                year: Some(1995),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    imdb_id: Some("tt0113277".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("movie ids");
        let notifier = WatchedNotifier::new(Arc::clone(&store));
        (store, notifier, user.id, movie)
    }

    #[tokio::test]
    async fn events_use_movie_ids_and_the_parent_shows_episode_ids() {
        let (store, notifier, user_id, movie) = seeded_notifier().await;

        assert!(notifier
            .build(user_id, i64::MAX)
            .await
            .expect("missing item")
            .is_none());
        assert!(notifier
            .build(i64::MAX, movie)
            .await
            .expect("missing user")
            .is_none());

        let movie_event = notifier
            .build(user_id, movie)
            .await
            .expect("movie event")
            .expect("identified movie");
        assert_eq!(movie_event.kind, "movie");
        assert_eq!(movie_event.imdb.as_deref(), Some("tt0113277"));
        assert_eq!(movie_event.tmdb, None);
        assert_eq!(movie_event.user, "viewer");
        assert!(movie_event.watched_at > 0);

        let library = store
            .create_library(&NewLibrary {
                name: "Shows".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("shows library");
        let show = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Severance".into(),
                year: Some(2022),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    tmdb_id: Some(95_457),
                    imdb_id: Some("tt11280740".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("show ids");
        let season = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Season,
                parent_id: Some(show),
                title: "Season 1".into(),
                year: None,
                season_number: Some(1),
                episode_number: None,
            })
            .await
            .expect("season");
        let episode = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Episode,
                parent_id: Some(season),
                title: "Good News About Hell".into(),
                year: None,
                season_number: Some(1),
                episode_number: Some(1),
            })
            .await
            .expect("episode");

        let event = notifier
            .build(user_id, episode)
            .await
            .expect("episode event")
            .expect("identified episode");
        assert_eq!(
            event,
            WatchedEvent {
                event: "watched".into(),
                kind: "episode".into(),
                tmdb: Some(95_457),
                imdb: Some("tt11280740".into()),
                season: Some(1),
                episode: Some(1),
                watched_at: event.watched_at,
                user: "viewer".into(),
            }
        );
        assert!(
            notifier
                .build(user_id, show)
                .await
                .expect("show is not a notification")
                .is_none(),
            "container rows are never sent to monarr"
        );
    }

    #[tokio::test]
    async fn enqueue_is_opt_in_and_serializes_an_actionable_event() {
        let (store, notifier, user_id, movie) = seeded_notifier().await;
        notifier
            .enqueue(user_id, movie)
            .await
            .expect("disabled no-op");
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 0)
        );

        store
            .put_setting(keys::MONARR_WATCHED_SYNC, "1")
            .await
            .expect("enable watched sync");
        notifier.enqueue(user_id, movie).await.expect("enqueue");
        let due = store.due_watched(1).await.expect("due row");
        let event: WatchedEvent = serde_json::from_str(&due[0].payload).expect("event json");
        assert_eq!(event.event, "watched");
        assert_eq!(event.imdb.as_deref(), Some("tt0113277"));
    }

    #[tokio::test]
    async fn delivery_marks_success_and_client_faults_terminal() {
        let (store, notifier, _, _) = seeded_notifier().await;
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_webhook(StatusCode::NO_CONTENT, Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        store
            .enqueue_watched(r#"{"event":"watched"}"#)
            .await
            .expect("enqueue");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("success counts"),
            (0, 1, 0)
        );
        let received = received.lock().await;
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0, "secret");
        assert_eq!(received[0].1, r#"{"event":"watched"}"#);
        drop(received);

        let bad = serve_webhook(
            StatusCode::UNPROCESSABLE_ENTITY,
            Arc::new(Mutex::new(vec![])),
        )
        .await;
        store
            .put_setting(keys::MONARR_URL, &bad)
            .await
            .expect("bad url");
        store
            .enqueue_watched("{}")
            .await
            .expect("enqueue bad payload");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("client counts"),
            (0, 1, 1)
        );
    }

    #[tokio::test]
    async fn delivery_retries_server_faults_but_not_missing_configuration() {
        let (store, notifier, _, _) = seeded_notifier().await;
        store
            .enqueue_watched("{}")
            .await
            .expect("enqueue unconfigured");
        notifier.deliver_due().await;
        assert_eq!(
            store
                .watched_outbox_counts()
                .await
                .expect("unconfigured counts"),
            (0, 0, 1)
        );

        let retry_store: Arc<dyn Store> =
            Arc::new(SqliteStore::open_in_memory().expect("retry store"));
        let retry_notifier = WatchedNotifier::new(Arc::clone(&retry_store));
        let unavailable = serve_webhook(
            StatusCode::SERVICE_UNAVAILABLE,
            Arc::new(Mutex::new(vec![])),
        )
        .await;
        retry_store
            .enqueue_watched("{}")
            .await
            .expect("enqueue retry");
        let entry = retry_store
            .due_watched(1)
            .await
            .expect("claim retry")
            .pop()
            .expect("retry row");
        retry_notifier
            .attempt(entry.clone(), &unavailable, "key")
            .await;
        assert_eq!(
            retry_store
                .watched_outbox_counts()
                .await
                .expect("retry counts"),
            (1, 0, 0)
        );

        retry_store
            .enqueue_watched("{}")
            .await
            .expect("enqueue exhausted retry");
        let mut exhausted = retry_store
            .due_watched(1)
            .await
            .expect("claim exhausted retry")
            .pop()
            .expect("exhausted retry row");
        exhausted.attempts = BACKOFF.len() as i64;
        retry_notifier.attempt(exhausted, &unavailable, "key").await;
        assert_eq!(
            retry_store
                .watched_outbox_counts()
                .await
                .expect("exhausted counts"),
            (1, 0, 1)
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("reserve refused address");
        let refused = format!("http://{}", listener.local_addr().expect("refused address"));
        drop(listener);
        let (message, permanent) = post(&refused, "key", "{}")
            .await
            .expect_err("connect fails");
        assert!(!permanent);
        assert!(message.contains("cannot reach Curator"));

        let runner = tokio::spawn(Arc::clone(&retry_notifier).run(drain_authority(
            &retry_store,
            "node-a",
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
            WatchedLeasePolicy::PRODUCTION,
        )));
        tokio::task::yield_now().await;
        runner.abort();
        assert!(runner.await.expect_err("runner cancelled").is_cancelled());
    }

    /// A node with no vote delivers nothing from the outbox, and a promoted
    /// one starts without a restart.
    ///
    /// Like the Trakt sync, this gate *is* the mechanism: the outbox drain
    /// takes no cluster lease anywhere, so deleting the three lines has every
    /// learner delivering the whole cluster's watched notifications alongside
    /// the voters — and left every test green.
    ///
    /// The observable is the outbox itself. With Curator unpaired a delivery
    /// attempt is a permanent failure, so a row moving from pending to failed
    /// is proof the drain ran and a row staying pending is proof it did not.
    #[tokio::test]
    async fn a_node_without_a_vote_delivers_nothing_from_the_outbox() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct MovableAuthority(AtomicBool);

        #[plurx_core::cluster::coordination::cluster_job_async_trait]
        impl plurx_core::cluster::coordination::ClusterJobAuthority for MovableAuthority {
            async fn may_run_cluster_jobs(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }

        let (store, notifier, _user, _movie) = seeded_notifier().await;
        store.enqueue_watched("{}").await.expect("enqueue");
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (1, 0, 0)
        );

        let authority = Arc::new(MovableAuthority(AtomicBool::new(false)));
        let runner = tokio::spawn(Arc::clone(&notifier).run(drain_authority(
            &store,
            "node-a",
            Arc::clone(&authority) as Arc<dyn ClusterJobAuthority>,
            WatchedLeasePolicy::PRODUCTION,
        )));

        // The interval's first tick fires immediately, so this covers two.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (1, 0, 0),
            "a node with no vote must not have delivered from the outbox"
        );

        authority.0.store(true, Ordering::SeqCst);
        let drained = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if store.watched_outbox_counts().await.expect("counts") != (1, 0, 0) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        drained.expect("a promoted node drains without a restart");
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 1),
            "unpaired Curator is a permanent failure, which is what a real drain records"
        );

        runner.abort();
    }

    // ---- K-03 M1: the drain's tick policy -------------------------------
    //
    // A scripted store stands in for the authority so each test controls
    // exactly what the local hint sees and counts every call by cost:
    // `claims` are Raft proposals, `settings_reads` are authority reads.

    use plurx_core::store::watched_drain::{
        CuratorTarget, WatchedDrainStore, HINT_FORCE_INTERVAL, IDLE_TICK_MAX, SETTINGS_REFRESH,
    };
    use std::sync::atomic::AtomicBool;

    #[derive(Default)]
    struct ScriptedOutbox {
        configured: AtomicBool,
        /// What the local replica shows.
        hint: AtomicBool,
        /// Rows only the authority holds.
        authority_rows: AtomicU64,
        claims: AtomicU64,
        settings_reads: AtomicU64,
    }

    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl WatchedDrainStore for ScriptedOutbox {
        async fn curator_target(&self) -> Result<CuratorTarget, plurx_core::error::StoreError> {
            self.settings_reads.fetch_add(1, Ordering::SeqCst);
            Ok(if self.configured.load(Ordering::SeqCst) {
                CuratorTarget {
                    url: "http://curator".to_owned(),
                    key: "key".to_owned(),
                }
            } else {
                CuratorTarget::default()
            })
        }

        async fn outbox_hint(&self) -> Result<bool, plurx_core::error::StoreError> {
            Ok(self.hint.load(Ordering::SeqCst))
        }

        async fn claim_due(
            &self,
            _limit: i64,
        ) -> Result<Vec<OutboxEntry>, plurx_core::error::StoreError> {
            self.claims.fetch_add(1, Ordering::SeqCst);
            let rows = self.authority_rows.swap(0, Ordering::SeqCst);
            Ok((0..rows)
                .map(|id| OutboxEntry {
                    id: id as i64,
                    payload: "{}".to_owned(),
                    attempts: 0,
                    last_error: String::new(),
                    status: "pending".to_owned(),
                    next_at: 0,
                    claim_until: 60,
                })
                .collect())
        }
    }

    /// Drive passes on a virtual clock, sleeping exactly what the drain asks
    /// for, until `until` returns true or `limit` elapses. Returns when.
    async fn drive(
        drain: &mut WatchedDrain,
        store: &ScriptedOutbox,
        start: std::time::Instant,
        limit: Duration,
        mut until: impl FnMut(&plurx_core::store::watched_drain::DrainPass, Duration) -> bool,
    ) -> Option<Duration> {
        let mut at = Duration::ZERO;
        while at <= limit {
            let pass = drain.pass(store, start + at, BATCH).await.expect("pass");
            if until(&pass, at) {
                return Some(at);
            }
            at += drain.delay();
        }
        None
    }

    /// A row enqueued on this node is claimed on the next pass even though
    /// the local replica does not show it yet, at the base cadence.
    #[tokio::test]
    async fn watched_drain_claims_a_locally_enqueued_row_on_the_next_pass() {
        let store = ScriptedOutbox::default();
        store.configured.store(true, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let mut drain = WatchedDrain::new();
        // Settle into the idle ceiling first.
        for second in 0..40 {
            let _ = drain
                .pass(&store, start + Duration::from_secs(second), BATCH)
                .await
                .expect("idle pass");
        }
        let claims_before = store.claims.load(Ordering::SeqCst);
        store.authority_rows.store(1, Ordering::SeqCst);
        drain.wake();
        assert_eq!(drain.delay(), BASE_TICK, "a local enqueue is served at 1 s");
        let pass = drain
            .pass(&store, start + Duration::from_secs(41), BATCH)
            .await
            .expect("woken pass");
        assert_eq!(pass.outcome, TickOutcome::Claimed);
        assert_eq!(pass.rows.len(), 1);
        assert_eq!(store.claims.load(Ordering::SeqCst), claims_before + 1);
    }

    /// A row visible only on the authority — the hint stuck at "nothing" —
    /// is still claimed within the 30 s forced-claim bound.
    #[tokio::test]
    async fn watched_drain_claims_a_row_the_hint_cannot_see_within_thirty_seconds() {
        let store = ScriptedOutbox::default();
        store.configured.store(true, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let mut drain = WatchedDrain::new();
        let first = drain.pass(&store, start, BATCH).await.expect("first pass");
        assert_eq!(
            first.outcome,
            TickOutcome::EmptyClaim,
            "a fresh drain asks once"
        );
        store.authority_rows.store(1, Ordering::SeqCst);
        let claimed_at = drive(
            &mut drain,
            &store,
            start,
            Duration::from_secs(120),
            |pass, _| pass.outcome == TickOutcome::Claimed,
        )
        .await
        .expect("the forced claim must find the row");
        assert!(
            claimed_at <= HINT_FORCE_INTERVAL,
            "claimed at {claimed_at:?}, later than the forced-claim bound"
        );
        assert_eq!(
            store.claims.load(Ordering::SeqCst),
            2,
            "one fresh claim, one forced"
        );
    }

    /// An unconfigured Curator costs no claim at all over an idle outbox,
    /// and its settings are re-read every 60 s so a pairing on another node
    /// is noticed.
    #[tokio::test]
    async fn watched_drain_unconfigured_makes_no_claims_and_rereads_settings_each_minute() {
        let store = ScriptedOutbox::default();
        let start = std::time::Instant::now();
        let mut drain = WatchedDrain::new();
        let _ = drive(
            &mut drain,
            &store,
            start,
            Duration::from_secs(130),
            |pass, _| {
                assert_eq!(pass.outcome, TickOutcome::SkippedUnconfigured);
                false
            },
        )
        .await;
        assert_eq!(store.claims.load(Ordering::SeqCst), 0);
        assert_eq!(
            store.settings_reads.load(Ordering::SeqCst),
            3,
            "read at 0 s, and again once each {SETTINGS_REFRESH:?}"
        );

        // Paired elsewhere: the next refresh sees it and the drain claims.
        store.configured.store(true, Ordering::SeqCst);
        store.authority_rows.store(1, Ordering::SeqCst);
        store.hint.store(true, Ordering::SeqCst);
        let claimed = drive(
            &mut drain,
            &store,
            start + Duration::from_secs(131),
            SETTINGS_REFRESH + IDLE_TICK_MAX,
            |pass, _| pass.outcome == TickOutcome::Claimed,
        )
        .await;
        assert!(
            claimed.is_some(),
            "a Curator paired on another node is seen within a refresh"
        );
    }

    /// Rows waiting on an unconfigured Curator are still failed permanently,
    /// as before — but only once the authority confirms it is unconfigured.
    #[tokio::test]
    async fn watched_drain_rechecks_settings_before_claiming_for_an_unconfigured_curator() {
        let store = ScriptedOutbox::default();
        let start = std::time::Instant::now();
        let mut drain = WatchedDrain::new();
        let _ = drain.pass(&store, start, BATCH).await.expect("idle pass");
        assert_eq!(store.settings_reads.load(Ordering::SeqCst), 1);
        store.hint.store(true, Ordering::SeqCst);
        store.authority_rows.store(1, Ordering::SeqCst);
        let pass = drain
            .pass(&store, start + Duration::from_secs(2), BATCH)
            .await
            .expect("pending pass");
        assert_eq!(pass.outcome, TickOutcome::Claimed);
        assert!(!pass.target.configured());
        assert_eq!(
            store.settings_reads.load(Ordering::SeqCst),
            2,
            "the cached 'unconfigured' is confirmed on the authority first"
        );
    }

    /// Twenty empty passes back off to the 10 s ceiling; a wake returns the
    /// cadence to 1 s at once, and so does a local settings write.
    #[tokio::test]
    async fn watched_drain_backs_off_to_ten_seconds_and_a_wake_returns_it_to_one() {
        let store = ScriptedOutbox::default();
        store.configured.store(true, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let mut drain = WatchedDrain::new();
        let mut at = Duration::ZERO;
        let mut delays = Vec::new();
        for _ in 0..20 {
            let _ = drain.pass(&store, start + at, BATCH).await.expect("pass");
            delays.push(drain.delay());
            at += drain.delay();
        }
        assert!(
            delays.iter().all(|delay| *delay <= IDLE_TICK_MAX),
            "{delays:?}"
        );
        assert!(
            delays
                .iter()
                .filter(|delay| **delay == IDLE_TICK_MAX)
                .count()
                >= 10,
            "an idle drain spends its time at the ceiling: {delays:?}"
        );
        assert!(
            store.claims.load(Ordering::SeqCst) <= 1 + at.as_secs() / HINT_FORCE_INTERVAL.as_secs(),
            "only forced claims while idle"
        );
        drain.wake();
        assert_eq!(drain.delay(), BASE_TICK);
        let _ = drain.pass(&store, start + at, BATCH).await.expect("pass");
        at += drain.delay();
        let _ = drain.pass(&store, start + at, BATCH).await.expect("pass");
        assert!(drain.delay() > BASE_TICK, "and backs off again once idle");
        drain.settings_changed();
        assert_eq!(drain.delay(), BASE_TICK);
    }

    /// The loop itself: a row enqueued through `on_watched` on this node is
    /// delivered within about a second even from the idle ceiling, because
    /// the enqueue wakes the drain.
    #[tokio::test]
    async fn watched_drain_delivers_a_local_enqueue_within_a_second_from_idle() {
        let (store, notifier, user, movie) = seeded_notifier().await;
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_webhook(StatusCode::NO_CONTENT, Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        store
            .put_setting(keys::MONARR_WATCHED_SYNC, "1")
            .await
            .expect("sync on");
        let runner = tokio::spawn(Arc::clone(&notifier).run(drain_authority(
            &store,
            "node-a",
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
            WatchedLeasePolicy::PRODUCTION,
        )));
        // Let the drain take its lease, make its fresh claim and back off.
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(notifier.outcome_count(TickOutcome::SkippedHint) > 0);

        let queued_at = std::time::Instant::now();
        notifier.on_watched(user, movie).await;
        let delivered = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !received.lock().await.is_empty() {
                    return queued_at.elapsed();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a local enqueue must be delivered promptly");
        assert!(
            delivered < Duration::from_millis(1_500),
            "delivered after {delivered:?}"
        );
        runner.abort();
    }

    // ---- K-03 M2: one drainer per cluster --------------------------------

    /// Two drains over one store: one owns `watched:outbox` and drains, the
    /// other only ever records `not_owner`. Killing the owner (its heartbeat
    /// dies with it) hands the drain to the other within TTL + retry.
    #[tokio::test]
    async fn watched_singleton_one_node_drains_and_the_other_takes_over_after_the_owner_dies() {
        let (store, notifier_a, _, _) = seeded_notifier().await;
        let notifier_b = WatchedNotifier::new(Arc::clone(&store));
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_webhook(StatusCode::NO_CONTENT, Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        let policy = WatchedLeasePolicy {
            ttl: Duration::from_millis(900),
            heartbeat: Duration::from_millis(300),
            retry: Duration::from_millis(100),
        };
        let unclustered = || -> Arc<dyn ClusterJobAuthority> {
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority)
        };
        let owner_of = |store: Arc<dyn Store>| async move {
            let now = unix_ms();
            match store
                .acquire_lease(OUTBOX_LEASE, "probe", now, now + 1)
                .await
                .expect("probe")
            {
                plurx_core::cluster::coordination::LeaseClaim::Held { owner_node_id, .. } => {
                    Some(owner_node_id)
                }
                plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) => {
                    let _ = store.release_lease(&lease, now).await;
                    None
                }
            }
        };

        let runner_a = tokio::spawn(Arc::clone(&notifier_a).run(drain_authority(
            &store,
            "node-a",
            unclustered(),
            policy,
        )));
        tokio::time::timeout(Duration::from_secs(5), async {
            while owner_of(Arc::clone(&store)).await.as_deref() != Some("node-a") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("node-a takes the drain");
        let runner_b = tokio::spawn(Arc::clone(&notifier_b).run(drain_authority(
            &store,
            "node-b",
            unclustered(),
            policy,
        )));

        store.enqueue_watched("{}").await.expect("enqueue");
        tokio::time::timeout(Duration::from_secs(5), async {
            while received.lock().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the owner drains");
        let acquires_before = notifier_b.lease_acquires.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(notifier_b.outcome_count(TickOutcome::NotOwner) > 0);
        assert_eq!(
            notifier_b.lease_acquires.load(Ordering::Relaxed),
            acquires_before,
            "while the lease is visibly live, a non-owner's retry is a local read, not an acquire proposal"
        );
        for outcome in [
            TickOutcome::Claimed,
            TickOutcome::EmptyClaim,
            TickOutcome::SkippedHint,
        ] {
            assert_eq!(
                notifier_b.outcome_count(outcome),
                0,
                "a non-owner must not touch the outbox ({})",
                outcome.as_str()
            );
        }
        assert_eq!(
            owner_of(Arc::clone(&store)).await.as_deref(),
            Some("node-a")
        );

        // Kill the owner: its heartbeat dies with the task, the lease runs out.
        runner_a.abort();
        let _ = runner_a.await;
        let died = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(5), async {
            while owner_of(Arc::clone(&store)).await.as_deref() != Some("node-b") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("node-b takes over");
        assert!(
            died.elapsed() <= policy.ttl + policy.retry + Duration::from_millis(500),
            "failover took {:?}",
            died.elapsed()
        );
        store
            .enqueue_watched("{}")
            .await
            .expect("enqueue after failover");
        tokio::time::timeout(Duration::from_secs(5), async {
            while received.lock().await.len() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the successor drains");
        runner_b.abort();
    }
}

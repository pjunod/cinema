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
//! the settings page says in as many words what it sends. Binge plans add
//! the exceptions each person chose (docs/features/PIPELINE-CONTRACT-BINGE.md):
//! an active plan member's events on that plan's show, an anonymous `holder`,
//! and the person's own plan actions are sent whatever the setting says, and
//! each row's `consent` says which rule queued it.
//!
//! **Decided in the watch write.** The events themselves (`started`,
//! `watched` with its `source`, `unwatched`, each with `issuer`, `user_id`,
//! `at` and `seq`) are written to the outbox by the same statement that
//! writes the progress or the mark, on both backends
//! (`plurx_core::store::watch_signal`). This module only delivers them, in
//! order per user and show, and adds a user's wire id at delivery when none
//! had been allocated when the event was written.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use plurx_core::cluster::coordination::{ClusterJobAuthority, StoreCoordinator};
use plurx_core::store::watched_drain::{TickOutcome, WatchedDrain, BASE_TICK};
use plurx_core::store::{JellyfinEntityKind, OutboxEntry, Store};
use plurxd_base::job_lease::{self, acquire_cluster_job_with_policy, ActiveJobLease};
use plurxd_playback::playback_control::unix_ms;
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

/// A row about a show with an open binge plan keeps retrying a transport
/// error or a 5xx at the last step of [`BACKOFF`] for as long as it takes:
/// Curator offloads on what these rows say, so giving up on one would leave
/// it acting on a stale picture (docs/features/PIPELINE-CONTRACT-BINGE.md).
/// A 4xx is still terminal.
fn retry_delay(attempts: i64) -> Duration {
    let step = usize::try_from(attempts.max(1) - 1).unwrap_or(usize::MAX);
    BACKOFF[step.min(BACKOFF.len() - 1)]
}

/// The most a `Retry-After` from Curator can push a retry out.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(600);

/// How long a normal row may keep meeting busy answers (408/429) once its
/// attempts are spent, counted from when it was queued. A binge-plan row
/// keeps trying.
const BUSY_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

/// When to try a retryable failure again: the backoff step, or Curator's
/// `Retry-After` when it asked for longer, capped at [`RETRY_AFTER_CAP`].
fn retry_wait(attempts: i64, retry_after: Option<Duration>) -> Duration {
    retry_delay(attempts).max(retry_after.unwrap_or_default().min(RETRY_AFTER_CAP))
}

/// Why a delivery did not land.
#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) message: String,
    /// Trying again cannot help.
    permanent: bool,
    /// Curator's `Retry-After`, in seconds, on a 408 or 429.
    retry_after: Option<Duration>,
    /// A 408 or 429: Curator is up and asked for time. It does not count
    /// toward the attempt limit.
    busy: bool,
}

impl Failure {
    fn new(message: impl Into<String>, permanent: bool) -> Self {
        Self {
            message: message.into(),
            permanent,
            retry_after: None,
            busy: false,
        }
    }
}

/// `Retry-After` as delay-seconds. The HTTP-date form is not honoured: the
/// backoff applies instead.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// How many to drain per tick. A backlog clears over several passes rather
/// than opening fifty connections to a Curator that has just come back up and
/// is, by definition, least able to take them.
const BATCH: i64 = 20;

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
    /// The binge plan-show poller, run by whichever node holds
    /// [`OUTBOX_LEASE`] (no lease of its own).
    binge: crate::binge::BingePoller,
}

impl WatchedNotifier {
    pub fn new(store: Arc<dyn Store>) -> Arc<Self> {
        Self::with_binge_poller(store, crate::binge::BingePoller::production())
    }

    pub(crate) fn with_binge_poller(
        store: Arc<dyn Store>,
        binge: crate::binge::BingePoller,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            wake: Notify::new(),
            settings: Notify::new(),
            outcomes: [const { AtomicU64::new(0) }; 5],
            lease_acquires: AtomicU64::new(0),
            binge,
        })
    }

    /// Something on this node changed what the binge poller would read
    /// (a plan was started, joined or left): poll on the owner's next pass
    /// rather than at the 5-minute tick. A wake on a node that does not own
    /// the drain waits for the owner's own tick.
    pub fn binge_wake(&self) {
        self.binge.wake();
        self.wake.notify_one();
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

    /// A watch write on this node may have queued a signal: claim on the
    /// next pass instead of waiting for the local hint. The row itself was
    /// written by the store in the same statement as the watch write; this
    /// only makes its delivery prompt, so a missed call costs at most the
    /// drain's idle tick.
    pub fn wake(&self) {
        self.wake.notify_one();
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
            self.binge.stop();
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
            self.binge.stop();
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
        // Started, never awaited: the poll runs as its own task under its
        // own timeout, so a slow Curator read cannot hold up delivery.
        if let Some(held) = owner.as_ref() {
            self.binge.on_owner_pass(&self.store, held.loss_token());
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
            .get_setting_pair(
                plurx_core::store::keys::MONARR_URL,
                plurx_core::store::keys::MONARR_API_KEY,
            )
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
            Some(Failure::new("monarr is not configured", true))
        } else if event_of(&entry.payload).as_deref() == Some("binge_sync") {
            match self.snapshot(&entry, url, key).await {
                Some(outcome) => outcome,
                // Replaced by a fresh snapshot: nothing to settle.
                None => return,
            }
        } else {
            match self.consented(&entry).await {
                // A store read that failed is worth another try.
                Err(msg) => Some(Failure::new(msg, false)),
                // An admin turned "Send watch state to Curator" off after
                // this row was queued, or a member left the plan whose
                // membership queued it. The consent covered sending, not
                // just queueing, so the row is not sent.
                Ok(false) if entry.consent == "member" => Some(Failure::new(
                    "not sent: no longer in the binge plan, and \"Send watch state to Curator\" is off",
                    true,
                )),
                Ok(false) => Some(Failure::new(
                    "not sent: \"Send watch state to Curator\" was turned off",
                    true,
                )),
                Ok(true) => match self.with_identity(&entry).await {
                    // A store read that failed is worth another try, never
                    // a reason to fail the row.
                    Err(msg) => Some(Failure::new(msg, false)),
                    // Curator answers a `seq` it has already applied with
                    // `200 {"matched":true,"applied":false}`: delivered.
                    Ok(payload) if !is_plan_event(&payload) => post(url, key, &payload).await.err(),
                    // A Curator without binge plans answers a plan event
                    // `200 {"matched":false}`: it ignored it. Settling that
                    // as delivered would record a join or start Curator
                    // never took, so it fails for good instead. A leave
                    // waits instead while Curator may be without plans (the
                    // last poll said so, or none has read it yet): a
                    // Curator downgraded and upgraded again still holds the
                    // person as a member. A Curator known to have plans
                    // answers a leave so only for a plan it no longer has.
                    Ok(payload) => match post_answer(url, key, &payload).await {
                        Ok(answer) if ignored(&answer) => Some(Failure::new(
                            "Curator does not support binge plans (matched: false)",
                            !(event_of(&payload).as_deref() == Some("binge_leave")
                                && self.binge.curator_has_plans() != Some(true)),
                        )),
                        Ok(_) => None,
                        Err(failure) => Some(failure),
                    },
                },
            }
        };

        entry.attempts += 1;
        let exhausted = !entry.plan_show && entry.attempts as usize > BACKOFF.len();
        // Busy answers do not spend attempts, but a normal row does not wait
        // on them for more than a day.
        let busy_too_long =
            exhausted && now().saturating_sub(entry.created_at) >= BUSY_LIMIT.as_secs() as i64;
        match err {
            None => {
                entry.status = "ok".to_owned();
                entry.last_error.clear();
                entry.next_at = 0;
            }
            Some(Failure {
                message: msg,
                permanent,
                busy,
                ..
            }) if permanent || (exhausted && (!busy || busy_too_long)) => {
                entry.status = "failed".to_owned();
                entry.last_error = msg.clone();
                entry.next_at = 0;
                tracing::warn!(
                    target: "plurxd::integrate",
                    attempts = entry.attempts, error = %msg,
                    "giving up on a watched notification"
                );
            }
            Some(Failure {
                message: msg,
                retry_after,
                ..
            }) => {
                entry.status = "pending".to_owned();
                entry.last_error = msg;
                entry.next_at = now() + retry_wait(entry.attempts, retry_after).as_secs() as i64;
            }
        }
        if let Err(e) = self.store.settle_watched(&entry).await {
            tracing::warn!(target: "plurxd::integrate", error = %e, "recording a delivery outcome");
        }
    }

    /// A `binge_sync` snapshot, sent as written only while it is still true
    /// (`binge_sync_current`): Curator counts a snapshot fresh from when it
    /// receives it, so one built before a newer event, or naming someone who
    /// has since left, must not arrive as if current. That is also the
    /// consent check: an old snapshot never names a member who left, was
    /// deleted, or whose plan ended. One that is no longer true is not sent
    /// and not failed: it is deleted and the poller woken, which builds a
    /// fresh one only while Curator has plans and the cluster is ready
    /// (`None`). Curator answers `{"matched": false}` when it has no
    /// such plan (it ended, or Curator lost its plans): nothing is recorded
    /// as delivered by a snapshot, so that settles `ok`, and the poller is
    /// woken to catch the mirror up.
    async fn snapshot(&self, entry: &OutboxEntry, url: &str, key: &str) -> Option<Option<Failure>> {
        match self.store.binge_sync_current(entry.id).await {
            Err(error) => Some(Some(Failure::new(
                format!("reading the binge snapshot: {error}"),
                false,
            ))),
            Ok(false) => {
                match self.store.binge_sync_drop(entry.id).await {
                    // The poller builds the replacement, under its own
                    // Curator and cluster checks, on the next pass.
                    Ok(_) => self.binge_wake(),
                    // The claim lapses and the next pass looks again.
                    Err(error) => {
                        tracing::warn!(target: "plurxd::integrate", %error, "dropping a stale binge snapshot");
                    }
                }
                None
            }
            Ok(true) => Some(match post_answer(url, key, &entry.payload).await {
                Ok(answer) => {
                    if ignored(&answer) {
                        self.binge.wake();
                    }
                    None
                }
                Err(failure) => Some(failure),
            }),
        }
    }

    /// Whether the row may still be sent, read again at delivery. A row sent
    /// under "Send watch state to Curator" (`consent = 'setting'`) depends on
    /// it; an active plan member's own show (`member`) on still being an
    /// active member of that plan, or else on the setting. A `holder`
    /// (`anonymous`, which names no one) and the person's own plan action
    /// (`action`) were consented to when they were queued.
    async fn consented(&self, entry: &OutboxEntry) -> Result<bool, String> {
        match entry.consent.as_str() {
            "setting" => {}
            "member" => {
                if self
                    .store
                    .binge_member_consent_holds(entry.id)
                    .await
                    .map_err(|e| format!("reading the binge membership: {e}"))?
                {
                    return Ok(true);
                }
            }
            _ => return Ok(true),
        }
        self.store
            .get_setting(plurx_core::store::keys::MONARR_WATCHED_SYNC)
            .await
            .map(|value| value.as_deref() == Some("1"))
            .map_err(|e| format!("reading the watch-state consent: {e}"))
    }

    /// The body to send: as written, plus the user's wire id when the row
    /// names a user and the body has none yet. The id is permanent once
    /// allocated, so adding it here says the same as writing it at enqueue
    /// would have; allocation is a random id, which replicated SQL cannot
    /// make. A user deleted since is sent without one, as an old cinema's
    /// event would be.
    async fn with_identity(&self, entry: &OutboxEntry) -> Result<String, String> {
        // A `holder` is sent exactly as written, never with the person's
        // id. Its `user_ref` is `NULL` as well (the person is in
        // `anon_user`), so an older drain that ignores `consent` cannot
        // name it either.
        if entry.consent == "anonymous" {
            return Ok(entry.payload.clone());
        }
        let Some(user_ref) = entry.user_ref else {
            return Ok(entry.payload.clone());
        };
        let Ok(serde_json::Value::Object(mut body)) =
            serde_json::from_str::<serde_json::Value>(&entry.payload)
        else {
            return Ok(entry.payload.clone());
        };
        if body.contains_key("user_id") {
            return Ok(entry.payload.clone());
        }
        let wire = self
            .store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[user_ref])
            .await
            .map_err(|e| format!("reading the user's wire id: {e}"))?;
        if let Some(wire) = wire.into_iter().next() {
            body.insert(
                "user_id".to_owned(),
                serde_json::Value::String(wire.wire_id),
            );
        }
        serde_json::to_string(&body).map_err(|e| e.to_string())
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
/// A binge plan event (`binge_start`, `binge_join`, `binge_leave`,
/// `binge_end`; a `binge_sync` snapshot is delivered by its own rules before
/// this is asked).
fn is_plan_event(payload: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .and_then(|body| body.get("event")?.as_str().map(|e| e.starts_with("binge_")))
        .unwrap_or(false)
}

/// The body's `event`.
fn event_of(payload: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()?
        .get("event")?
        .as_str()
        .map(str::to_owned)
}

/// Curator's `{"matched": false}`: the event was not for anything it has.
fn ignored(answer: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(answer)
        .ok()
        .is_some_and(|answer| answer.get("matched") == Some(&serde_json::Value::Bool(false)))
}

async fn post(url: &str, key: &str, payload: &str) -> Result<(), Failure> {
    post_answer(url, key, payload).await.map(drop)
}

/// POST one webhook call and return Curator's answer body on a 2xx. The
/// direct `binge_status` read uses it as well as delivery.
pub(crate) async fn post_answer(url: &str, key: &str, payload: &str) -> Result<String, Failure> {
    let url = normalize_monarr_url(url);
    let target = format!("{url}/api/v1/webhooks/plurx");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("plurx/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| Failure::new(e.to_string(), true))?;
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
            Failure::new(format!("cannot reach Curator at {url}: {deepest}"), false)
        })?;
    let status = resp.status();
    if status.is_success() {
        return resp
            .text()
            .await
            .map_err(|e| Failure::new(format!("reading Curator's answer: {e}"), false));
    }
    // 401/403 is a key that will not grow rights; 404 is a Curator too old to
    // have the route; 400/422 is a payload it will reject just as firmly the
    // fourth time. 5xx is Curator having a moment, and so are 408 (it timed
    // the request out) and 429 (it asked us to slow down, perhaps saying for
    // how long).
    let busy = matches!(
        status,
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
    );
    Err(Failure {
        message: format!("monarr returned {status}"),
        permanent: status.is_client_error() && !busy,
        retry_after: busy.then(|| retry_after(resp.headers())).flatten(),
        busy,
    })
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
    use plurx_core::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};
    use plurx_core::store::keys;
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

    /// "Send watch state to Curator" on, as delivery re-checks it.
    async fn consent(store: &Arc<dyn Store>) {
        store
            .put_setting(keys::MONARR_WATCHED_SYNC, "1")
            .await
            .expect("consent");
    }

    /// A webhook fake that answers every call with `status` and `body`.
    async fn serve_answer(
        status: StatusCode,
        body: &'static str,
        received: Arc<Mutex<Vec<String>>>,
    ) -> String {
        let app = axum::Router::new().route(
            "/api/v1/webhooks/plurx",
            post_route(move |sent: String| {
                let received = Arc::clone(&received);
                async move {
                    received.lock().await.push(sent);
                    (status, body)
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

    /// The store writes the event in the mark itself; delivery sends it with
    /// the identity fields, adding the user's wire id the first time it is
    /// needed, and treats Curator's stale-`seq` answer as delivered.
    #[tokio::test]
    async fn a_store_written_signal_is_delivered_with_the_users_wire_id() {
        let (store, notifier, user_id, movie) = seeded_notifier().await;
        store
            .set_watched_tree(user_id, movie, true)
            .await
            .expect("mark without consent");
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 0),
            "nothing leaves plurx unless an admin turned it on"
        );
        store
            .put_setting(keys::MONARR_WATCHED_SYNC, "1")
            .await
            .expect("consent");
        store
            .set_watched_tree(user_id, movie, false)
            .await
            .expect("unmark");
        store
            .set_watched_tree(user_id, movie, true)
            .await
            .expect("mark");

        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_answer(
            StatusCode::OK,
            r#"{"matched":true,"applied":false}"#,
            Arc::clone(&received),
        )
        .await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        // Head-of-line: the mark waits until the unmark before it is settled.
        notifier.deliver_due().await;
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("delivered"),
            (0, 2, 0),
            "a stale-seq answer is a delivery, not a failure"
        );
        let wire = store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[user_id])
            .await
            .expect("wire id")
            .pop()
            .expect("allocated at delivery")
            .wire_id;
        let issuer = store.instance_id().await.expect("issuer");
        let sent = received
            .lock()
            .await
            .iter()
            .map(|body| serde_json::from_str::<serde_json::Value>(body).expect("json body"))
            .collect::<Vec<_>>();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["event"], "unwatched");
        assert_eq!(sent[1]["event"], "watched");
        assert_eq!(sent[1]["source"], "mark");
        assert_eq!(sent[1]["kind"], "movie");
        assert_eq!(sent[1]["imdb"], "tt0113277");
        assert_eq!(sent[1]["user"], "viewer");
        for body in &sent {
            assert_eq!(body["user_id"], wire.as_str(), "{body}");
            assert_eq!(body["issuer"], issuer.as_str(), "{body}");
        }
        assert!(sent[0]["seq"].as_i64() < sent[1]["seq"].as_i64());
    }

    /// The plan-show rule (phase 1 builds it; phase 2 sets the column): a
    /// transport error or a 5xx is retried at the capped backoff however many
    /// attempts it has taken, and a 4xx is still terminal.
    #[tokio::test]
    async fn plan_show_rows_retry_transport_errors_and_5xx_forever_but_4xx_is_terminal() {
        assert_eq!(retry_delay(1), Duration::from_secs(5));
        assert_eq!(retry_delay(3), Duration::from_secs(120));
        assert_eq!(retry_delay(400), Duration::from_secs(120));

        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        consent(&store).await;
        let notifier = WatchedNotifier::new(Arc::clone(&store));
        let claim = |store: Arc<dyn Store>| async move {
            let mut entry = store
                .due_watched(1)
                .await
                .expect("claim")
                .pop()
                .expect("row");
            entry.plan_show = true;
            entry.attempts = 40;
            entry
        };
        let unavailable = serve_answer(
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            Arc::new(Mutex::new(vec![])),
        )
        .await;
        store.enqueue_watched("{}").await.expect("enqueue 5xx");
        let before = now();
        notifier
            .attempt(claim(Arc::clone(&store)).await, &unavailable, "key")
            .await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("5xx counts"),
            (1, 0, 0),
            "a plan-show row is never failed for a 5xx"
        );
        assert!(
            store.due_watched(1).await.expect("backing off").is_empty(),
            "the retry waits out the capped backoff"
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("reserve refused address");
        let refused = format!("http://{}", listener.local_addr().expect("refused address"));
        drop(listener);
        let retry_store: Arc<dyn Store> =
            Arc::new(SqliteStore::open_in_memory().expect("retry store"));
        consent(&retry_store).await;
        let retry_notifier = WatchedNotifier::new(Arc::clone(&retry_store));
        retry_store
            .enqueue_watched("{}")
            .await
            .expect("enqueue transport");
        retry_notifier
            .attempt(claim(Arc::clone(&retry_store)).await, &refused, "key")
            .await;
        assert_eq!(
            retry_store
                .watched_outbox_counts()
                .await
                .expect("transport counts"),
            (1, 0, 0),
            "a plan-show row is never failed for a transport error"
        );

        let rejected = serve_answer(StatusCode::FORBIDDEN, "", Arc::new(Mutex::new(vec![]))).await;
        let terminal_store: Arc<dyn Store> =
            Arc::new(SqliteStore::open_in_memory().expect("terminal store"));
        consent(&terminal_store).await;
        let terminal_notifier = WatchedNotifier::new(Arc::clone(&terminal_store));
        terminal_store
            .enqueue_watched("{}")
            .await
            .expect("enqueue 4xx");
        let mut entry = claim(Arc::clone(&terminal_store)).await;
        entry.attempts = 0;
        terminal_notifier.attempt(entry, &rejected, "key").await;
        assert_eq!(
            terminal_store
                .watched_outbox_counts()
                .await
                .expect("4xx counts"),
            (0, 0, 1),
            "a 4xx stays terminal for a plan show"
        );
        assert!(now() - before < 120, "the test outran its own backoff");
    }

    /// A webhook fake that answers every call with `status` and a
    /// `Retry-After` of `seconds`.
    async fn serve_retry_after(status: StatusCode, seconds: &'static str) -> String {
        let app = axum::Router::new().route(
            "/api/v1/webhooks/plurx",
            post_route(move || async move { (status, [("retry-after", seconds)], "") }),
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

    /// 408 and 429 are Curator asking for time, not refusing the event: the
    /// row retries, after the `Retry-After` it gave (capped), while the other
    /// client errors stay terminal.
    #[tokio::test]
    async fn busy_answers_retry_after_their_retry_after_and_other_4xx_are_terminal() {
        assert_eq!(retry_wait(1, None), Duration::from_secs(5));
        assert_eq!(
            retry_wait(1, Some(Duration::from_secs(90))),
            Duration::from_secs(90)
        );
        assert_eq!(
            retry_wait(1, Some(Duration::from_secs(86_400))),
            RETRY_AFTER_CAP
        );
        assert_eq!(
            retry_wait(3, Some(Duration::from_secs(1))),
            Duration::from_secs(120),
            "a short Retry-After never undercuts the backoff"
        );

        for (status, seconds) in [
            (StatusCode::TOO_MANY_REQUESTS, "90"),
            (StatusCode::REQUEST_TIMEOUT, "soon"),
        ] {
            let failure = post(&serve_retry_after(status, seconds).await, "key", "{}")
                .await
                .expect_err("busy");
            assert!(!failure.permanent, "{status} is retried");
            assert_eq!(
                failure.retry_after,
                seconds.parse().ok().map(Duration::from_secs),
                "{status}"
            );

            let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
            consent(&store).await;
            let notifier = WatchedNotifier::new(Arc::clone(&store));
            store.enqueue_watched("{}").await.expect("enqueue");
            let mut entry = store
                .due_watched(1)
                .await
                .expect("claim")
                .pop()
                .expect("row");
            // Past the attempt limit: a busy answer does not count toward it.
            entry.attempts = BACKOFF.len() as i64;
            notifier
                .attempt(entry, &serve_retry_after(status, seconds).await, "key")
                .await;
            assert_eq!(
                store.watched_outbox_counts().await.expect("counts"),
                (1, 0, 0),
                "{status} leaves the row pending"
            );
            assert!(
                store.due_watched(1).await.expect("backing off").is_empty(),
                "{status}: the retry waits"
            );
        }

        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::UNPROCESSABLE_ENTITY,
        ] {
            let failure = post(&serve_retry_after(status, "5").await, "key", "{}")
                .await
                .expect_err("refused");
            assert!(failure.permanent, "{status} is terminal");
            assert_eq!(failure.retry_after, None, "{status}");
        }
    }

    /// Busy answers do not spend a normal row's attempts, but a day after it
    /// was queued the next one fails it. A binge-plan row keeps waiting.
    #[tokio::test]
    async fn busy_answers_give_up_on_a_normal_row_after_a_day_but_not_on_a_plan_row() {
        for (plan_show, age, failed) in [
            (false, BUSY_LIMIT.as_secs() as i64 - 60, false),
            (false, BUSY_LIMIT.as_secs() as i64, true),
            (true, 30 * BUSY_LIMIT.as_secs() as i64, false),
        ] {
            let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
            consent(&store).await;
            let notifier = WatchedNotifier::new(Arc::clone(&store));
            store.enqueue_watched("{}").await.expect("enqueue");
            let mut entry = store
                .due_watched(1)
                .await
                .expect("claim")
                .pop()
                .expect("row");
            entry.attempts = BACKOFF.len() as i64;
            entry.plan_show = plan_show;
            entry.created_at = now() - age;
            notifier
                .attempt(
                    entry,
                    &serve_retry_after(StatusCode::TOO_MANY_REQUESTS, "1").await,
                    "key",
                )
                .await;
            assert_eq!(
                store.watched_outbox_counts().await.expect("counts"),
                if failed { (0, 0, 1) } else { (1, 0, 0) },
                "plan_show={plan_show}, queued {age}s ago"
            );
        }
    }

    /// The consent covers sending: a row queued while "Send watch state to
    /// Curator" was on is not sent once it is turned off.
    #[tokio::test]
    async fn rows_queued_with_consent_are_not_sent_after_it_is_withdrawn() {
        let (store, notifier, user_id, movie) = seeded_notifier().await;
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
        consent(&store).await;
        store
            .set_watched_tree(user_id, movie, true)
            .await
            .expect("mark with consent");
        assert_eq!(
            store.watched_outbox_counts().await.expect("queued"),
            (1, 0, 0)
        );
        store
            .put_setting(keys::MONARR_WATCHED_SYNC, "0")
            .await
            .expect("withdraw consent");
        notifier.deliver_due().await;
        assert!(received.lock().await.is_empty(), "the row was sent anyway");
        assert_eq!(
            store.watched_outbox_counts().await.expect("withdrawn"),
            (0, 0, 1),
            "the row is failed, not left to send when consent returns"
        );
    }

    /// A show with an open plan (41, TMDB 95396) and one episode, with
    /// `member` active in the plan and `holder` only holding a `holder_ref`.
    async fn plan_show(store: &Arc<dyn Store>, member: i64, holder: i64) -> i64 {
        use plurx_core::store::binge::{BingeEpisode, BingeHolderRef, BingePlanShow};
        let library = store
            .create_library(&NewLibrary {
                name: "Shows".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = |kind, parent_id, season, episode| NewItem {
            library_id: library.id,
            kind,
            parent_id,
            title: "Planned".into(),
            year: None,
            season_number: season,
            episode_number: episode,
        };
        let show = store
            .insert_item(&item(ItemKind::Show, None, None, None))
            .await
            .expect("show");
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    tmdb_id: Some(95_396),
                    ..Default::default()
                },
            )
            .await
            .expect("show ids");
        let season = store
            .insert_item(&item(ItemKind::Season, Some(show), Some(1), None))
            .await
            .expect("season");
        let episode = store
            .insert_item(&item(ItemKind::Episode, Some(season), Some(1), Some(1)))
            .await
            .expect("episode");
        store
            .replace_plan_shows(
                &[BingePlanShow {
                    plan_id: 41,
                    tmdb: Some(95_396),
                    imdb: None,
                    requested_by: None,
                }],
                10,
            )
            .await
            .expect("plan");
        let from = BingeEpisode {
            season: 1,
            episode: 1,
        };
        store
            .binge_member_activate(41, member, from, 20)
            .await
            .expect("member");
        let wire_id = store
            .jellyfin_entity_ids(plurx_core::store::JellyfinEntityKind::User, &[holder])
            .await
            .expect("holder's wire id")
            .pop()
            .expect("allocated")
            .wire_id
            .to_string();
        store
            .merge_holder_refs(
                &[plurx_core::store::binge::WiredHolderRef {
                    holder: BingeHolderRef {
                        plan_id: 41,
                        user_id: holder,
                        holder_ref: "h_holder".into(),
                    },
                    wire_id,
                }],
                0,
            )
            .await
            .expect("holder ref");
        episode
    }

    /// With "Send watch state to Curator" off, an active member's events on
    /// the plan's show are sent (joining was the consent), with the wire id
    /// added at delivery, and a `holder` is sent exactly as written: the
    /// drain never adds the person's id to it.
    #[tokio::test]
    async fn member_and_holder_rows_are_sent_with_the_setting_off() {
        let (store, notifier, member, _) = seeded_notifier().await;
        let holder = store
            .create_user("guest", "hash", false)
            .await
            .expect("guest")
            .id;
        let episode = plan_show(&store, member, holder).await;
        for user in [member, holder] {
            store
                .put_progress(user, episode, 60_000, Some(100_000))
                .await
                .expect("started");
        }
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_answer(StatusCode::OK, "{}", Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 2, 0),
            "the setting is off, and both rows were sent"
        );
        let wire = store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[member])
            .await
            .expect("wire id")
            .pop()
            .expect("allocated at delivery")
            .wire_id;
        let mut sent = received
            .lock()
            .await
            .iter()
            .map(|body| serde_json::from_str::<serde_json::Value>(body).expect("json body"))
            .collect::<Vec<_>>();
        sent.sort_by_key(|body| body["event"].as_str().map(str::to_owned));
        assert_eq!(sent[0]["event"], "holder");
        assert_eq!(sent[0]["holder_ref"], "h_holder");
        for key in ["user", "user_id", "seq"] {
            assert!(sent[0].get(key).is_none(), "{key} in {}", sent[0]);
        }
        assert_eq!(sent[1]["event"], "started");
        assert_eq!(sent[1]["user"], "viewer");
        assert_eq!(sent[1]["user_id"], wire.as_str());
    }

    /// A store-written `holder` has no `user_ref`, so even the version-1
    /// identity rule (it ignored `consent` and added the wire id to any row
    /// with a `user_ref`) leaves its body without a `user_id`: a rollback to
    /// an older drain cannot name a holder.
    #[tokio::test]
    async fn a_holder_row_cannot_be_named_by_an_older_drain() {
        let (store, notifier, member, _) = seeded_notifier().await;
        let holder = store
            .create_user("guest", "hash", false)
            .await
            .expect("guest")
            .id;
        let episode = plan_show(&store, member, holder).await;
        store
            .jellyfin_entity_ids(JellyfinEntityKind::User, &[holder])
            .await
            .expect("the holder has a wire id");
        store
            .put_progress(holder, episode, 60_000, Some(100_000))
            .await
            .expect("started");
        let entry = store
            .due_watched(10)
            .await
            .expect("claim")
            .into_iter()
            .find(|entry| entry.consent == "anonymous")
            .expect("holder row");
        assert_eq!(entry.user_ref, None);
        // The version-1 drain read every row as if it were `setting`.
        let as_v1 = OutboxEntry {
            consent: "setting".to_owned(),
            ..entry
        };
        let body: serde_json::Value =
            serde_json::from_str(&notifier.with_identity(&as_v1).await.expect("identity"))
                .expect("json body");
        assert_eq!(body["event"], "holder");
        assert!(body.get("user_id").is_none(), "{body}");
    }

    /// A plan-show row the store wrote keeps retrying a 5xx past the attempt
    /// limit that fails a normal row.
    #[tokio::test]
    async fn a_store_written_plan_show_row_stays_pending_through_5xx_past_four_attempts() {
        let (store, notifier, member, _) = seeded_notifier().await;
        let episode = plan_show(&store, member, member).await;
        store
            .put_progress(member, episode, 60_000, Some(100_000))
            .await
            .expect("started");
        let mut entry = store
            .due_watched(1)
            .await
            .expect("claim")
            .pop()
            .expect("row");
        assert!(entry.plan_show, "the trigger marks a plan show's row");
        assert_eq!(entry.consent, "member");
        entry.attempts = 4;
        let unavailable = serve_answer(
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            Arc::new(Mutex::new(vec![])),
        )
        .await;
        notifier.attempt(entry, &unavailable, "key").await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (1, 0, 0),
            "a fifth 5xx left the plan-show row pending"
        );
    }

    /// A Curator without binge plans answers a plan event `200
    /// {"matched":false}`: that fails the row for good, so a start or join it
    /// ignored is never recorded as delivered. Any other event answered so
    /// is delivered, as before.
    #[tokio::test]
    async fn a_plan_event_curator_did_not_match_fails_for_good() {
        let (store, notifier, _, _) = seeded_notifier().await;
        consent(&store).await;
        let base = serve_answer(
            StatusCode::OK,
            r#"{"matched":false}"#,
            Arc::new(Mutex::new(vec![])),
        )
        .await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        store
            .enqueue_watched(r#"{"event":"binge_join","plan_id":41}"#)
            .await
            .expect("plan event");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 1),
            "an ignored plan event failed"
        );
        store
            .enqueue_watched(r#"{"event":"watched"}"#)
            .await
            .expect("watch event");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 1, 1),
            "a watch event is delivered whatever Curator matched"
        );
    }

    /// A `binge_leave` Curator answers `{"matched":false}` waits while
    /// Curator may be without binge plans (the last poll said so, or none
    /// has read it), so a downgrade and upgrade cannot lose it; a Curator
    /// known to have plans answers so only for a plan that is gone, and the
    /// leave fails for good.
    #[tokio::test]
    async fn an_ignored_leave_waits_while_curator_may_be_without_plans() {
        for (plans, expected) in [
            (None, (1, 0, 0)),
            (Some(false), (1, 0, 0)),
            (Some(true), (0, 0, 1)),
        ] {
            let (store, notifier, _, _) = seeded_notifier().await;
            consent(&store).await;
            notifier.binge.set_curator_has_plans(plans);
            let base = serve_answer(
                StatusCode::OK,
                r#"{"matched":false}"#,
                Arc::new(Mutex::new(vec![])),
            )
            .await;
            store
                .put_setting(keys::MONARR_URL, &base)
                .await
                .expect("url");
            store
                .put_setting(keys::MONARR_API_KEY, "secret")
                .await
                .expect("key");
            store
                .enqueue_watched(r#"{"event":"binge_leave","plan_id":41}"#)
                .await
                .expect("leave");
            notifier.deliver_due().await;
            assert_eq!(
                store.watched_outbox_counts().await.expect("counts"),
                expected,
                "last poll: {plans:?}"
            );
        }
    }

    /// Plan 41 with `member` active and holding a wire id, one `binge_sync`
    /// snapshot queued, and the notifier paired to a Curator answering
    /// `status` and `body`: `(store, notifier, member, episode, received)`.
    async fn snapshot_case(
        status: StatusCode,
        body: &'static str,
    ) -> (
        Arc<dyn Store>,
        Arc<WatchedNotifier>,
        i64,
        i64,
        Arc<Mutex<Vec<String>>>,
    ) {
        let (store, notifier, member, _) = seeded_notifier().await;
        let holder = store
            .create_user("guest", "hash", false)
            .await
            .expect("guest")
            .id;
        let episode = plan_show(&store, member, holder).await;
        store
            .jellyfin_entity_ids(plurx_core::store::JellyfinEntityKind::User, &[member])
            .await
            .expect("wire id");
        store.instance_id().await.expect("issuer");
        assert_eq!(store.binge_sync_enqueue(now()).await.expect("snapshot"), 1);
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_answer(status, body, Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        (store, notifier, member, episode, received)
    }

    /// A snapshot still true is sent as written, and settles `ok` whether
    /// Curator matched the plan or answered `{"matched":false}` (nothing is
    /// recorded as delivered by a snapshot).
    #[tokio::test]
    async fn a_current_snapshot_is_sent_as_written_and_an_unmatched_one_settles_ok() {
        for answer in ["{}", r#"{"matched":false}"#] {
            let (store, notifier, _, _, received) = snapshot_case(StatusCode::OK, answer).await;
            notifier.deliver_due().await;
            assert_eq!(
                store.watched_outbox_counts().await.expect("counts"),
                (0, 1, 0),
                "{answer}"
            );
            let bodies = received.lock().await.clone();
            assert_eq!(bodies.len(), 1, "{answer}");
            let body: serde_json::Value = serde_json::from_str(&bodies[0]).expect("json");
            let mut fields = body
                .as_object()
                .expect("object")
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            fields.sort();
            assert_eq!(
                fields,
                ["at", "event", "issuer", "members", "plan_id"],
                "{answer}: sent as written, nothing added"
            );
            assert_eq!(body["event"], "binge_sync");
            assert_eq!(body["plan_id"], 41);
        }
    }

    /// A snapshot that stopped being true (the member has a newer event) is
    /// not sent: the drain deletes it and builds nothing, so a Curator
    /// without plans gets no fresh one. The poller builds the replacement,
    /// and only while Curator has plans.
    #[tokio::test]
    async fn a_stale_snapshot_is_dropped_and_only_the_poller_rebuilds_it() {
        let (store, notifier, member, episode, received) =
            snapshot_case(StatusCode::OK, "{}").await;
        notifier.binge.set_curator_has_plans(Some(false));
        store
            .set_watched_tree(member, episode, true)
            .await
            .expect("a newer event");
        notifier.deliver_due().await;
        let events = |bodies: &[String]| {
            bodies
                .iter()
                .map(|body| {
                    serde_json::from_str::<serde_json::Value>(body).expect("json")["event"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            events(&received.lock().await),
            vec!["watched".to_owned()],
            "the old snapshot was not sent"
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 1, 0),
            "delivery built no fresh snapshot"
        );
        let plans = notifier.binge.curator_has_plans() == Some(true);
        assert_eq!(
            crate::binge::sync_once(store.as_ref(), plans)
                .await
                .expect("unsupported"),
            crate::binge::SyncOutcome::NoPlans
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 1, 0),
            "nor the poller, while Curator has no plans"
        );
        assert_eq!(
            crate::binge::sync_once(store.as_ref(), true)
                .await
                .expect("supported"),
            crate::binge::SyncOutcome::Queued {
                holders: 0,
                snapshots: 1
            }
        );
        notifier.deliver_due().await;
        assert_eq!(
            events(&received.lock().await),
            vec!["watched".to_owned(), "binge_sync".to_owned()]
        );
        let last: serde_json::Value =
            serde_json::from_str(received.lock().await.last().expect("sent")).expect("json");
        assert_eq!(
            last["members"][0]["watched"],
            serde_json::json!([[1, 1]]),
            "the fresh snapshot carries the newer event"
        );
    }

    /// A snapshot Curator fails with a 5xx waits like any row; one it
    /// refuses fails, and the next one is queued once the failed one is
    /// 14 minutes old.
    #[tokio::test]
    async fn a_failed_snapshot_waits_or_is_replaced_next_cycle() {
        let (store, notifier, _, _, _) = snapshot_case(StatusCode::SERVICE_UNAVAILABLE, "").await;
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (1, 0, 0),
            "a 5xx leaves it pending"
        );
        let (store, notifier, _, _, _) = snapshot_case(StatusCode::FORBIDDEN, "").await;
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 1),
            "a 403 fails it"
        );
        let now = now();
        assert_eq!(store.binge_sync_enqueue(now).await.expect("too soon"), 0);
        assert_eq!(
            store
                .binge_sync_enqueue(now + plurx_core::store::binge::SYNC_MIN_AGE_SECS)
                .await
                .expect("next cycle"),
            1
        );
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (1, 0, 0),
            "the failed snapshot is replaced"
        );
    }

    /// A row queued under a member's consent is not sent by name once the
    /// person has left the plan (with "Send watch state to Curator" off).
    #[tokio::test]
    async fn a_members_queued_rows_are_not_sent_after_they_leave() {
        let (store, notifier, member, _) = seeded_notifier().await;
        let holder = store
            .create_user("guest", "hash", false)
            .await
            .expect("guest")
            .id;
        let episode = plan_show(&store, member, holder).await;
        store
            .put_progress(member, episode, 60_000, Some(100_000))
            .await
            .expect("started");
        assert!(store.binge_member_leave(41, member).await.expect("left"));
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = serve_answer(StatusCode::OK, "{}", Arc::clone(&received)).await;
        store
            .put_setting(keys::MONARR_URL, &base)
            .await
            .expect("url");
        store
            .put_setting(keys::MONARR_API_KEY, "secret")
            .await
            .expect("key");
        notifier.deliver_due().await;
        assert_eq!(
            store.watched_outbox_counts().await.expect("counts"),
            (0, 0, 1),
            "the member's row failed rather than going out by name"
        );
        assert!(received.lock().await.is_empty());
    }

    #[tokio::test]
    async fn delivery_marks_success_and_client_faults_terminal() {
        let (store, notifier, _, _) = seeded_notifier().await;
        consent(&store).await;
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
        consent(&retry_store).await;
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
        let failure = post(&refused, "key", "{}")
            .await
            .expect_err("connect fails");
        assert!(!failure.permanent);
        assert!(failure.message.contains("cannot reach Curator"));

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
                    user_ref: None,
                    plan_show: false,
                    created_at: 0,
                    consent: "setting".to_owned(),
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
        store
            .set_watched_tree(user, movie, true)
            .await
            .expect("mark queues a signal");
        notifier.wake();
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
        consent(&store).await;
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

//! Process-local authentication state owned by the HTTP application.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plurx_core::auth;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const PASSWORD_HASH_WORKERS: usize = 2;
const PASSWORD_HASH_WAITERS: usize = 16;
const PASSWORD_HASH_ADMISSION_WAIT: Duration = Duration::from_secs(2);
const LOGIN_THROTTLE_ENTRIES: usize = 4_096;
const LOGIN_THROTTLE_IDLE: Duration = Duration::from_secs(15 * 60);
const LOGIN_THROTTLE_WINDOW: Duration = Duration::from_secs(10 * 60);
const LOGIN_FREE_FAILURES: usize = 5;
const LOGIN_BACKOFF_CAP: Duration = Duration::from_secs(60);
const SIGN_IN_CODE_FAILURES: usize = 5;
const SIGN_IN_CODE_WINDOW: Duration = Duration::from_secs(10 * 60);
const LOGIN_PROXY_OBSERVATION_WINDOW: Duration = Duration::from_secs(60 * 60);
const LOGIN_PROXY_OBSERVATIONS: usize = 4_096;

/// Admission for Argon2 work: at most [`PASSWORD_HASH_WORKERS`] hashes run and
/// at most [`PASSWORD_HASH_WAITERS`] requests queue for one.
///
/// Held on the application's request state rather than in a process-wide static. Production builds
/// one state per process, so the bound is unchanged there; but every test
/// router used to share one pair of semaphores with every other test on
/// libtest's threads, and a test whose own setup hashed a password queued
/// behind strangers' hashes. Under a paused tokio clock that queue was fatal
/// rather than slow: the idle runtime auto-advanced straight through
/// [`PASSWORD_HASH_ADMISSION_WAIT`] and the setup answered 503 "password
/// verification capacity is busy".
#[derive(Clone)]
pub struct PasswordCapacity {
    active: Arc<Semaphore>,
    waiters: Arc<Semaphore>,
}

impl Default for PasswordCapacity {
    fn default() -> Self {
        Self {
            active: Arc::new(Semaphore::new(PASSWORD_HASH_WORKERS)),
            waiters: Arc::new(Semaphore::new(PASSWORD_HASH_WAITERS)),
        }
    }
}

impl PasswordCapacity {
    /// Keep the queue permit in the caller and transfer the active permit
    /// to the blocking worker. A cancelled caller releases its queue slot,
    /// while the running hash still owns the active one.
    pub async fn admit(&self) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let waiting = Arc::clone(&self.waiters).try_acquire_owned().ok()?;
        let active = tokio::time::timeout(
            PASSWORD_HASH_ADMISSION_WAIT,
            Arc::clone(&self.active).acquire_owned(),
        )
        .await
        .ok()?
        .ok()?;
        Some((waiting, active))
    }

    #[cfg(feature = "test-support")]
    pub async fn hold_active_workers_for_test(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.active)
            .acquire_many_owned(
                u32::try_from(PASSWORD_HASH_WORKERS).expect("worker count fits u32"),
            )
            .await
            .expect("worker permits")
    }
}

#[derive(Clone, Default)]
pub struct LoginThrottle {
    inner: Arc<Mutex<LoginThrottleState>>,
}

#[derive(Default)]
struct LoginThrottleState {
    pair: HashMap<(String, IpAddr), LoginFailures>,
    address: HashMap<IpAddr, LoginFailures>,
    sequence: u64,
    proxy_observations: VecDeque<LoginProxyObservation>,
}

struct LoginProxyObservation {
    at: tokio::time::Instant,
    address: IpAddr,
    forwarded: bool,
}

#[derive(Default)]
struct LoginFailures {
    failures: VecDeque<tokio::time::Instant>,
    last_used: u64,
}

impl LoginThrottle {
    pub fn check(&self, username: &str, address: IpAddr) -> Result<(), u64> {
        let now = tokio::time::Instant::now();
        let username = username_key(username);
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.prune(now);
        state.sequence = state.sequence.wrapping_add(1);
        let sequence = state.sequence;
        let pair_wait = state
            .pair
            .get_mut(&(username, address))
            .map(|entry| entry.retry_after(now, sequence))
            .unwrap_or_default();
        let address_wait = state
            .address
            .get_mut(&address)
            .map(|entry| entry.retry_after(now, sequence))
            .unwrap_or_default();
        let retry_after = pair_wait.max(address_wait);
        if retry_after == 0 {
            Ok(())
        } else {
            Err(retry_after)
        }
    }

    pub fn record_failure(&self, username: &str, address: IpAddr) {
        let now = tokio::time::Instant::now();
        let username = username_key(username);
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.prune(now);
        state.sequence = state.sequence.wrapping_add(1);
        let sequence = state.sequence;
        LoginThrottleState::make_room(&mut state.pair, &(username.clone(), address));
        state
            .pair
            .entry((username, address))
            .or_default()
            .record(now, sequence);
        LoginThrottleState::make_room(&mut state.address, &address);
        state
            .address
            .entry(address)
            .or_default()
            .record(now, sequence);
    }

    pub fn record_success(&self, username: &str, address: IpAddr) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pair.remove(&(username_key(username), address));
        // Deliberately retain the address-wide bucket. Clearing it with any
        // valid account would let a guesser reset distributed-username
        // protection using an account they control.
    }

    pub fn observe_proxy_shape(&self, address: IpAddr, forwarded: bool) {
        let now = tokio::time::Instant::now();
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.prune_proxy_observations(now);
        if state.proxy_observations.len() == LOGIN_PROXY_OBSERVATIONS {
            state.proxy_observations.pop_front();
        }
        state.proxy_observations.push_back(LoginProxyObservation {
            at: now,
            address,
            forwarded,
        });
    }

    pub fn unconfigured_proxy_advisory(&self) -> bool {
        let now = tokio::time::Instant::now();
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.prune_proxy_observations(now);
        let total = state.proxy_observations.len();
        if total == 0 {
            return false;
        }
        let mut by_address = HashMap::<IpAddr, (usize, bool)>::new();
        for observation in &state.proxy_observations {
            let entry = by_address.entry(observation.address).or_default();
            entry.0 += 1;
            entry.1 |= observation.forwarded;
        }
        by_address
            .values()
            .any(|(count, forwarded)| *forwarded && count.saturating_mul(2) > total)
    }
}

#[cfg(feature = "test-support")]
impl LoginThrottle {
    pub const FREE_FAILURES_FOR_TEST: usize = LOGIN_FREE_FAILURES;
    pub const ENTRY_LIMIT_FOR_TEST: usize = LOGIN_THROTTLE_ENTRIES;

    pub fn tracked_buckets_for_test(&self, username: &str, address: IpAddr) -> (bool, bool) {
        let state = self.inner.lock().expect("throttle state");
        (
            state.pair.contains_key(&(username_key(username), address)),
            state.address.contains_key(&address),
        )
    }

    pub fn bucket_counts_for_test(&self) -> (usize, usize) {
        let state = self.inner.lock().expect("throttle state");
        (state.pair.len(), state.address.len())
    }
}

impl LoginThrottleState {
    fn prune(&mut self, now: tokio::time::Instant) {
        self.pair.retain(|_, entry| entry.active(now));
        self.address.retain(|_, entry| entry.active(now));
    }

    fn prune_proxy_observations(&mut self, now: tokio::time::Instant) {
        while self.proxy_observations.front().is_some_and(|observation| {
            now.saturating_duration_since(observation.at) >= LOGIN_PROXY_OBSERVATION_WINDOW
        }) {
            self.proxy_observations.pop_front();
        }
    }

    fn make_room<K: std::hash::Hash + Eq + Clone>(map: &mut HashMap<K, LoginFailures>, key: &K) {
        if map.len() < LOGIN_THROTTLE_ENTRIES || map.contains_key(key) {
            return;
        }
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        {
            map.remove(&oldest);
        }
    }
}

impl LoginFailures {
    fn active(&mut self, now: tokio::time::Instant) -> bool {
        self.prune_window(now);
        self.failures
            .back()
            .is_some_and(|last| now.saturating_duration_since(*last) < LOGIN_THROTTLE_IDLE)
    }

    fn retry_after(&mut self, now: tokio::time::Instant, sequence: u64) -> u64 {
        self.prune_window(now);
        self.last_used = sequence;
        if self.failures.len() < LOGIN_FREE_FAILURES {
            return 0;
        }
        let exponent = (self.failures.len() - LOGIN_FREE_FAILURES).min(6) as u32;
        let backoff = Duration::from_secs((1_u64 << exponent).min(LOGIN_BACKOFF_CAP.as_secs()));
        let elapsed = self
            .failures
            .back()
            .map(|last| now.saturating_duration_since(*last))
            .unwrap_or(backoff);
        backoff
            .saturating_sub(elapsed)
            .as_secs()
            .max(u64::from(elapsed < backoff))
    }

    fn record(&mut self, now: tokio::time::Instant, sequence: u64) {
        self.prune_window(now);
        self.failures.push_back(now);
        self.last_used = sequence;
    }

    fn prune_window(&mut self, now: tokio::time::Instant) {
        while self
            .failures
            .front()
            .is_some_and(|seen| now.saturating_duration_since(*seen) >= LOGIN_THROTTLE_WINDOW)
        {
            self.failures.pop_front();
        }
    }
}

/// Wrong device sign-in codes per account: [`SIGN_IN_CODE_FAILURES`] in
/// [`SIGN_IN_CODE_WINDOW`], then refused until the oldest leaves the window.
/// In memory and per node, like [`LoginThrottle`], and bounded the same way. A
/// right code does not clear the count: a guesser can always claim a request
/// of their own.
#[derive(Clone, Default)]
pub struct SignInCodeThrottle {
    inner: Arc<Mutex<HashMap<i64, VecDeque<tokio::time::Instant>>>>,
}

impl SignInCodeThrottle {
    /// Count one attempt, or the seconds to wait. The attempt stands as a
    /// failure unless [`Self::release`] takes it back.
    pub fn begin(&self, user_id: i64) -> Result<tokio::time::Instant, u64> {
        let now = tokio::time::Instant::now();
        let mut accounts = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        accounts.retain(|_, failures| {
            failures.retain(|at| now.saturating_duration_since(*at) < SIGN_IN_CODE_WINDOW);
            !failures.is_empty()
        });
        if let Some(failures) = accounts.get(&user_id) {
            if failures.len() >= SIGN_IN_CODE_FAILURES {
                let waited = failures
                    .front()
                    .map_or(Duration::ZERO, |at| now.saturating_duration_since(*at));
                let left = SIGN_IN_CODE_WINDOW.saturating_sub(waited);
                return Err(left.as_secs() + u64::from(left.subsec_nanos() > 0));
            }
        } else if accounts.len() >= LOGIN_THROTTLE_ENTRIES {
            let oldest = accounts
                .iter()
                .min_by_key(|(_, failures)| failures.back().copied())
                .map(|(user_id, _)| *user_id);
            if let Some(oldest) = oldest {
                accounts.remove(&oldest);
            }
        }
        accounts.entry(user_id).or_default().push_back(now);
        Ok(now)
    }

    /// The attempt was not a wrong code.
    pub fn release(&self, user_id: i64, attempt: tokio::time::Instant) {
        let mut accounts = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(failures) = accounts.get_mut(&user_id) {
            if let Some(index) = failures.iter().position(|at| *at == attempt) {
                failures.remove(index);
            }
            if failures.is_empty() {
                accounts.remove(&user_id);
            }
        }
    }
}

fn username_key(username: &str) -> String {
    auth::hash_token(&username.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn wrong_sign_in_codes_are_limited_per_account_and_window() {
        let throttle = SignInCodeThrottle::default();
        // A right code never counts.
        for _ in 0..20 {
            let attempt = throttle.begin(1).expect("free");
            throttle.release(1, attempt);
        }
        for _ in 0..SIGN_IN_CODE_FAILURES {
            throttle.begin(1).expect("free failure");
            tokio::time::advance(Duration::from_secs(60)).await;
        }
        assert_eq!(throttle.begin(1), Err(300));
        assert!(throttle.begin(2).is_ok(), "accounts are independent");
        tokio::time::advance(Duration::from_secs(300)).await;
        assert!(throttle.begin(1).is_ok(), "the oldest left the window");
        assert!(throttle.begin(1).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn wrong_sign_in_code_history_is_bounded() {
        let throttle = SignInCodeThrottle::default();
        for user_id in 0..=LOGIN_THROTTLE_ENTRIES as i64 {
            throttle.begin(user_id).expect("first failure");
        }
        let tracked = throttle.inner.lock().expect("throttle").len();
        assert_eq!(tracked, LOGIN_THROTTLE_ENTRIES);
    }
}

//! The fenced lease heartbeat shared by legacy and copy analysis workers.

use crate::clock::clock_ms;
use plurx_core::error::StoreError;
use std::sync::Arc;
use std::time::Duration;

/// What became of one lease heartbeat tick, or one outcome write.
///
/// These are per-process counters, so they reset on restart — but a queue that
/// loses every lease it takes shows it within one scheduler pass, which is
/// what the store's cumulative lifecycle counters could not do from a scrape.
#[derive(Clone, Copy)]
pub(crate) enum LeaseEvent {
    /// The store moved the lease we asked it to move.
    Renewed,
    /// The renewal errored. The lease is still ours until its deadline.
    RenewFailed,
    /// The renewal matched no row: another node owns it now.
    Lost,
    /// No renewal succeeded before the lease we held ran out.
    Expired,
    /// A terminal write — fail, yield or complete — matched no row or errored,
    /// so the row keeps whatever state the sweep eventually gives it.
    OutcomeWriteLost,
}

/// Receive lease events for the dispatcher that owns their counters.
pub(crate) trait LeaseEventSink: Send + Sync {
    fn lease_event(&self, event: LeaseEvent);
}

/// One queue row's lease: what it names in a log line, and its terms.
pub(crate) struct LeaseHeartbeat {
    /// `fragment-index` or `analysis-request`.
    pub(crate) queue: &'static str,
    /// `cache_key:target_node_id`, or the request id.
    pub(crate) row: String,
    pub(crate) fence: i64,
    pub(crate) attempts: i64,
    /// The expiry the claim granted. Everything after it is measured on the
    /// runtime clock from a successful renewal.
    pub(crate) known_expiry_ms: i64,
    pub(crate) lease_ms: i64,
    pub(crate) renew_every: Duration,
    pub(crate) metrics: Arc<dyn LeaseEventSink>,
    pub(crate) stop: tokio_util::sync::CancellationToken,
    pub(crate) lost: tokio_util::sync::CancellationToken,
}

/// Renew one queue row's lease until the work stops, the row stops being ours,
/// or the lease we actually hold runs out.
///
/// Three properties, each of which was absent from the two heartbeats this
/// replaces, and the first of which cost seventy-two hours of index builds:
///
/// * **The first tick is consumed.** `tokio::time::interval` completes its
///   first tick immediately, so a renewal that always fails — as the
///   fragment-index one did, refused by the placeholder validator before any
///   I/O — declared the lease lost microseconds after the claim, before the
///   worker had read the catalog row.
/// * **A store error is not a lost lease.** `STORE_TIMEOUT` is three seconds
///   and the lease is sixty; abandoning a build the moment one renewal times
///   out throws away work this node still holds the right to finish. Errors
///   are retried on the next tick.
/// * **The deadline is an arm, not a check.** Tolerating errors is only safe
///   while the lease is genuinely alive, and sampling `clock_ms()` on ticks
///   can overrun the other nodes' sweep by a whole store timeout. Racing each
///   renewal against a timer that expires with the lease self-fences at the
///   moment the lease we know about runs out. That timer is measured on the
///   runtime clock rather than the wall clock, so an NTP step cannot extend a
///   lease the other nodes are already counting down.
///
/// Taking a closure rather than a `Store` is deliberate: `Store` is a blanket
/// implementation over two dozen traits, so a stub is not a test double this
/// repository can afford, and the behaviour worth testing is the loop.
impl LeaseHeartbeat {
    pub(crate) async fn run<Renew, Renewal>(self, mut renew: Renew)
    where
        Renew: FnMut(i64, i64) -> Renewal + Send,
        Renewal: std::future::Future<Output = Result<bool, StoreError>> + Send,
    {
        let Self {
            queue,
            row,
            fence,
            attempts,
            known_expiry_ms,
            lease_ms,
            renew_every,
            metrics,
            stop,
            lost,
        } = self;
        let mut ticker = tokio::time::interval(renew_every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The immediate first tick belongs to the claim that just happened.
        ticker.tick().await;
        let mut expires_at = tokio::time::Instant::now() + lease_time_remaining(known_expiry_ms);
        loop {
            let deadline = tokio::time::sleep_until(expires_at);
            tokio::pin!(deadline);
            tokio::select! {
                () = stop.cancelled() => break,
                () = &mut deadline => {
                    metrics.lease_event(LeaseEvent::Expired);
                    lost.cancel();
                    tracing::warn!(
                        target: "plurxd::job_manager",
                        queue, row, fence, attempts,
                        "analysis lease expired without a successful renewal"
                    );
                    break;
                }
                _ = ticker.tick() => {}
            }
            let now = clock_ms();
            let issued_at = tokio::time::Instant::now();
            let requested_expiry_ms = now.saturating_add(lease_ms);
            let renewal = renew(now, requested_expiry_ms);
            tokio::pin!(renewal);
            let renewed = tokio::select! {
                // A renewal still in flight at retirement is dropped rather
                // than drained. What makes that safe is not the fence — `fail`
                // and `yield` leave it unchanged — but `AND state = 'running'`
                // in both renew statements: a late renewal cannot move a row
                // the outcome write has already settled.
                () = stop.cancelled() => break,
                () = &mut deadline => {
                    metrics.lease_event(LeaseEvent::Expired);
                    lost.cancel();
                    tracing::warn!(
                        target: "plurxd::job_manager",
                        queue, row, fence, attempts,
                        "analysis lease renewal exceeded its deadline and self-fenced"
                    );
                    break;
                }
                result = &mut renewal => result,
            };
            match renewed {
                Ok(true) => {
                    metrics.lease_event(LeaseEvent::Renewed);
                    // Anchored to the moment the renewal was *issued*, not the
                    // moment it was acknowledged. The row now reads
                    // `now + lease_ms` for the `now` sampled above; anchoring
                    // to the acknowledgement would put this fence a whole
                    // store round-trip past the expiry every other node is
                    // counting down — the overrun this deadline exists to
                    // prevent.
                    expires_at = issued_at + Duration::from_millis(lease_ms.max(0) as u64);
                }
                Ok(false) => {
                    // Retirement races the renewal it interrupted. A row that
                    // stopped being ours *because this worker settled it* is
                    // not a lost lease, and reporting it as one is how a
                    // signal that exists to be trusted becomes noise.
                    if stop.is_cancelled() {
                        break;
                    }
                    metrics.lease_event(LeaseEvent::Lost);
                    lost.cancel();
                    tracing::warn!(
                        target: "plurxd::job_manager",
                        queue,
                        row,
                        fence,
                        attempts,
                        "analysis lease lost: the row is no longer ours"
                    );
                    break;
                }
                Err(error) => {
                    if stop.is_cancelled() {
                        break;
                    }
                    metrics.lease_event(LeaseEvent::RenewFailed);
                    tracing::warn!(
                        target: "plurxd::job_manager",
                        queue, row, fence, attempts, %error,
                        "analysis lease renewal failed; retrying before the lease expires"
                    );
                }
            }
        }
    }
}

fn lease_time_remaining(expires_at_unix_ms: i64) -> std::time::Duration {
    let now_unix_ms = clock_ms();
    std::time::Duration::from_millis(expires_at_unix_ms.saturating_sub(now_unix_ms).max(0) as u64)
}

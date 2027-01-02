//! One absolute head deadline per hop. No wall clocks cross machines.
//! Body progress is governed independently by the relay's idle rule.
use axum::http::{Extensions, HeaderMap};
use plurxd_app::sharing_client::REQUEST_BUDGET_HEADER;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

pub(super) const MEDIA: Duration = Duration::from_secs(8);
pub(super) const DIRECT: Duration = crate::transcode::source_actor::SOURCE_RESOURCE_WINDOW;
pub(super) const CONTROL: Duration = Duration::from_secs(9);
pub(super) const COMMAND: Duration = Duration::from_secs(4);
pub(super) const TRANSIT: Duration = Duration::from_millis(100);
const ANSWER: Duration = Duration::from_millis(50);

/// Sample the incoming member link before reading the envelope. Never
/// expand the existing cluster transit reserve on an unmeasured link.
pub(crate) struct MemberHop {
    began: Instant,
    rtt: Duration,
}
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for MemberHop {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            began: Instant::now(),
            rtt: measured(&parts.extensions),
        })
    }
}
impl MemberHop {
    pub(super) fn deadline(&self, remaining_ms: u32) -> Instant {
        self.began
            + Duration::from_millis(u64::from(remaining_ms)).saturating_sub(self.rtt.max(TRANSIT))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Budget(pub Instant);

// One viewer waits on at most one Source open before the response head.
// Joined viewers have separate deadlines but observe the same open. Only
// the phase flag crosses tasks, never custody or a cancellation handle.
tokio::task_local! {
    static VIEWER_OPEN: std::cell::OnceCell<SourceWait>;
}

#[derive(Clone, Default)]
pub(super) struct SourceWait(Arc<AtomicBool>);

impl SourceWait {
    pub(super) fn attach(&self) {
        // Forwarded requests and body reopens have no viewer head timer.
        let _ = VIEWER_OPEN.try_with(|slot| slot.set(self.clone()));
    }

    pub(super) fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(super) async fn during<T>(&self, io: impl std::future::Future<Output = T>) -> T {
        self.0.store(true, Ordering::Release);
        let result = io.await;
        // Clear before the authority recheck. If the open itself times out,
        // retain its last phase for the waiters racing the same deadline.
        self.0.store(false, Ordering::Release);
        result
    }
}

fn provided(headers: &HeaderMap) -> Option<Duration> {
    let mut values = headers.get_all(REQUEST_BUDGET_HEADER).iter();
    let first = values.next()?;
    let ms = first
        .to_str()
        .ok()
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|_| values.next().is_none())
        .unwrap_or(0);
    Some(Duration::from_millis(u64::from(ms)))
}
fn measured(extensions: &Extensions) -> Duration {
    extensions
        .get::<crate::connection_link::TcpLink>()
        .and_then(|link| link.sample())
        .map_or(Duration::ZERO, |sample| {
            Duration::from_micros(u64::from(sample.rtt_us))
        })
}
impl Budget {
    pub(super) fn viewer(headers: &HeaderMap, extensions: &Extensions, cap: Duration) -> Self {
        let allowance = provided(headers).unwrap_or(cap).min(cap);
        Self(Instant::now() + allowance.saturating_sub(measured(extensions).max(ANSWER)))
    }
    /// Bound all admission and authority reads through publication of the
    /// head. Accepted driver monitors retain any physical registration debt.
    pub(super) async fn receiver_head(
        self,
        head: impl std::future::Future<Output = axum::response::Response>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        VIEWER_OPEN.scope(std::cell::OnceCell::new(), async move {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(self.0.into()) => {
                    if VIEWER_OPEN.with(|slot| slot.get().is_some_and(SourceWait::active)) {
                        super::shared_receiver_playback::retry_response(crate::sharing_client::persistence::LiveRetry::RECONNECTING)
                    } else {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
                    }
                },
                response = head => response,
            }
        }).await
    }
    pub(super) fn source(headers: &HeaderMap, extensions: &Extensions) -> Option<Self> {
        // The Receiver already subtracted the identity RTT. Reserve time
        // for the final grant read and the typed not-yet response as well.
        let allowance = provided(headers)?.min(DIRECT);
        Some(Self(
            Instant::now() + allowance.saturating_sub(measured(extensions).max(ANSWER)),
        ))
    }
    pub(super) fn work(self) -> Instant {
        self.0.checked_sub(ANSWER).unwrap_or(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_deadlines_never_expand_across_hops() {
        for (outer, limit) in [
            (MEDIA, DIRECT),
            (DIRECT, DIRECT),
            (CONTROL, CONTROL),
            (CONTROL, COMMAND),
        ] {
            for ms in [0, 1, 50, 100, 500, 8000, 25000, u32::MAX] {
                let mut headers = HeaderMap::new();
                headers.insert(REQUEST_BUDGET_HEADER, ms.into());
                let deadline = Budget::viewer(&headers, &Extensions::new(), outer).0;
                let now = Instant::now();
                let mut left = deadline.saturating_duration_since(now);
                assert!(left <= Duration::from_millis(u64::from(ms)).min(outer));
                for rtt in [
                    TRANSIT,
                    Duration::from_millis(80),
                    Duration::from_millis(230),
                ] {
                    let hop = MemberHop { began: now, rtt };
                    let next = hop
                        .deadline(left.as_millis() as u32)
                        .saturating_duration_since(now)
                        .min(limit);
                    assert!(next <= left && (next.is_zero() || next + rtt.max(TRANSIT) <= left));
                    left = next;
                }
                headers.insert(REQUEST_BUDGET_HEADER, (left.as_millis() as u32).into());
                let source = Budget::source(&headers, &Extensions::new()).expect("provided budget");
                assert!(
                    source.work() <= source.0
                        && source.0.saturating_duration_since(Instant::now()) <= left
                );
            }
        }
        let mut headers = HeaderMap::new();
        assert!(provided(&headers).is_none());
        headers.insert(
            REQUEST_BUDGET_HEADER,
            "bogus".parse().expect("malformed value"),
        );
        assert_eq!(provided(&headers), Some(Duration::ZERO));
        headers.append(REQUEST_BUDGET_HEADER, "9000".parse().expect("second value"));
        assert_eq!(provided(&headers), Some(Duration::ZERO));
    }
}

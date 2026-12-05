//! Ending a Plex transcode (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md
//! §4 "End and sweep", T0 F9, F19).
//!
//! Cinema sends `stop` first and then a `stopped` timeline, so the playing
//! account's history records where the viewer left off. Only the `stop`
//! answer decides the settlement: 2xx or 404 means Plex holds no transcode.
//! A 401 from `stop` itself means the token can no longer reach the session,
//! so nobody can stop it and it is settled as `token_refused`. Every other
//! failure is retried with backoff until the lease has been past expiry for
//! five minutes, and then settled as `expired`: Plex ends an unreported
//! transcode on its own well within that time (F11).

use std::time::Duration;

use plurx_plex::playback::{SessionWire, StopOutcome, TimelineState};
use plurx_plex::{PlexToken, PmsClient, PmsError};

/// How long after lease expiry an unstoppable session is given up on.
pub(crate) const EXPIRY_GRACE_MS: i64 = 5 * 60 * 1000;

/// How a Plex session was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settlement {
    Stopped,
    Absent,
    TokenRefused,
    Expired,
}

impl Settlement {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Absent => "absent",
            Self::TokenRefused => "token_refused",
            Self::Expired => "expired",
        }
    }
}

impl From<Settlement> for plurx_core::sharing_plex_sessions::PlexEndSettled {
    fn from(settlement: Settlement) -> Self {
        match settlement {
            Settlement::Stopped => Self::Stopped,
            Settlement::Absent => Self::Absent,
            Settlement::TokenRefused => Self::TokenRefused,
            Settlement::Expired => Self::Expired,
        }
    }
}

/// What one end attempt decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndAttempt {
    Settled(Settlement),
    /// Try again after this long.
    Retry(Duration),
}

/// Where the viewer was when the session ended, for the stopped timeline.
#[derive(Debug, Clone)]
pub(crate) struct LastPosition {
    pub(crate) rating_key: String,
    pub(crate) time_ms: i64,
    pub(crate) duration_ms: i64,
}

/// One end attempt against the server.
pub(crate) async fn end_once(
    client: &PmsClient,
    token: &PlexToken,
    wire: &SessionWire,
    position: Option<&LastPosition>,
    attempt: u32,
    now_ms: i64,
    lease_expires_ms: i64,
) -> EndAttempt {
    let stopped = client.stop(token, wire).await;
    if stopped.is_ok() {
        if let Some(p) = position {
            // History only: the transcode is already gone, so a failed
            // report changes nothing about the settlement.
            let _ = client
                .timeline(
                    token,
                    wire,
                    &p.rating_key,
                    TimelineState::Stopped,
                    p.time_ms.min(p.duration_ms),
                    p.duration_ms,
                )
                .await;
        }
    }
    decide(stopped, attempt, now_ms, lease_expires_ms)
}

/// The settlement rule, apart from the network.
pub(crate) fn decide(
    stopped: Result<StopOutcome, PmsError>,
    attempt: u32,
    now_ms: i64,
    lease_expires_ms: i64,
) -> EndAttempt {
    match stopped {
        Ok(StopOutcome::Stopped) => EndAttempt::Settled(Settlement::Stopped),
        Ok(StopOutcome::Absent) => EndAttempt::Settled(Settlement::Absent),
        // The playing token can hold no session: refused (401), or refused
        // this session's stop (403, as `body()` answered both before 403 was
        // kept apart).
        Err(PmsError::Unauthorized | PmsError::Forbidden) => {
            EndAttempt::Settled(Settlement::TokenRefused)
        }
        Err(_) if now_ms >= lease_expires_ms.saturating_add(EXPIRY_GRACE_MS) => {
            EndAttempt::Settled(Settlement::Expired)
        }
        Err(_) => EndAttempt::Retry(backoff(attempt)),
    }
}

/// 2 s, 4 s, 8 s … capped at one minute.
pub(crate) fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(2u64.saturating_pow(attempt.saturating_add(1)).min(60))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPIRES: i64 = 1_000_000;

    #[test]
    fn stop_answers_settle() {
        assert_eq!(
            decide(Ok(StopOutcome::Stopped), 0, 0, EXPIRES),
            EndAttempt::Settled(Settlement::Stopped)
        );
        assert_eq!(
            decide(Ok(StopOutcome::Absent), 0, 0, EXPIRES),
            EndAttempt::Settled(Settlement::Absent)
        );
        assert_eq!(
            decide(Err(PmsError::Unauthorized), 0, 0, EXPIRES),
            EndAttempt::Settled(Settlement::TokenRefused)
        );
        assert_eq!(
            decide(Err(PmsError::Forbidden), 0, 0, EXPIRES),
            EndAttempt::Settled(Settlement::TokenRefused)
        );
    }

    #[test]
    fn other_failures_retry_until_the_grace_has_passed() {
        let errors: [fn() -> PmsError; 4] = [
            || PmsError::Status(403),
            || PmsError::Status(500),
            || PmsError::Transport("down".into()),
            || PmsError::WrongServer,
        ];
        for error in errors {
            assert_eq!(
                decide(Err(error()), 3, EXPIRES + EXPIRY_GRACE_MS - 1, EXPIRES),
                EndAttempt::Retry(Duration::from_secs(16)),
                "{:?}",
                error()
            );
            assert_eq!(
                decide(Err(error()), 3, EXPIRES + EXPIRY_GRACE_MS, EXPIRES),
                EndAttempt::Settled(Settlement::Expired)
            );
        }
    }

    #[test]
    fn backoff_is_capped() {
        assert_eq!(backoff(0), Duration::from_secs(2));
        assert_eq!(backoff(4), Duration::from_secs(32));
        assert_eq!(backoff(5), Duration::from_secs(60));
        assert_eq!(backoff(u32::MAX), Duration::from_secs(60));
    }
}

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
//!
//! A direct play has no transcode to stop (F32: `stop` answers 404). Its End
//! is the `stopped` timeline alone, which takes it out of Plex's session
//! list at once (F37); a direct session Plex never hears from again is
//! reaped within 4 minutes (F33).

use std::time::Duration;

use plurx_plex::playback::{SessionWire, StopOutcome, TimelineState};
use plurx_plex::{PlexToken, PmsClient, PmsError};

/// How long after lease expiry an unstoppable session is given up on.
pub(crate) const EXPIRY_GRACE_MS: i64 = 5 * 60 * 1000;

/// How long after lease expiry Plex has reaped a direct session nobody
/// reads or reports (F33: still listed at 120 s, gone by 240 s).
pub(crate) const DIRECT_REAP_MS: i64 = 4 * 60 * 1000;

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

/// One direct End attempt: the `stopped` timeline at the viewer's last
/// position (0 when none was reported: harmless, F34, F39), and no `stop`.
pub(crate) async fn end_direct_once(
    client: &PmsClient,
    token: &PlexToken,
    wire: &SessionWire,
    position: &LastPosition,
    attempt: u32,
    now_ms: i64,
    lease_expires_ms: i64,
) -> EndAttempt {
    let stopped = client
        .timeline(
            token,
            wire,
            &position.rating_key,
            TimelineState::Stopped,
            position.time_ms.clamp(0, position.duration_ms.max(0)),
            position.duration_ms.max(0),
        )
        .await;
    decide_direct(stopped, attempt, now_ms, lease_expires_ms)
}

/// The direct settlement rule, apart from the network: a `stopped`
/// timeline Plex took settles `stopped`; a refused token can end nothing
/// (`token_refused`); anything else is retried until Plex has reaped the
/// session on its own, lease plus [`DIRECT_REAP_MS`], then `expired`.
pub(crate) fn decide_direct(
    stopped: Result<(), PmsError>,
    attempt: u32,
    now_ms: i64,
    lease_expires_ms: i64,
) -> EndAttempt {
    match stopped {
        Ok(()) => EndAttempt::Settled(Settlement::Stopped),
        Err(PmsError::Unauthorized | PmsError::Forbidden) => {
            EndAttempt::Settled(Settlement::TokenRefused)
        }
        Err(_) if now_ms >= lease_expires_ms.saturating_add(DIRECT_REAP_MS) => {
            EndAttempt::Settled(Settlement::Expired)
        }
        Err(_) => EndAttempt::Retry(backoff(attempt)),
    }
}

/// A direct row no actor holds and nothing could be sent for (no token of
/// its account, no verified connection): it settles `absent` once Plex has
/// reaped it, lease plus [`DIRECT_REAP_MS`] (F33). `None` until then.
pub(crate) fn direct_orphan(now_ms: i64, lease_expires_ms: i64) -> Option<Settlement> {
    (now_ms >= lease_expires_ms.saturating_add(DIRECT_REAP_MS)).then_some(Settlement::Absent)
}

/// A direct row no actor holds (the sweep, a supersession from another
/// node), after its `stopped` timeline at 0 (its real position died with
/// its owner; a timeline at 0 records nothing, F39): Plex took it and
/// delisted the session at once (F37), `absent`; a refused token ends
/// nothing, `token_refused`; anything else waits for Plex's own reap.
pub(crate) fn direct_orphan_told(
    sent: Result<(), PmsError>,
    now_ms: i64,
    lease_expires_ms: i64,
) -> Option<Settlement> {
    match sent {
        Ok(()) => Some(Settlement::Absent),
        Err(PmsError::Unauthorized | PmsError::Forbidden) => Some(Settlement::TokenRefused),
        Err(_) => direct_orphan(now_ms, lease_expires_ms),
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
    fn a_direct_end_is_its_stopped_timeline_and_never_a_stop() {
        assert_eq!(
            decide_direct(Ok(()), 0, 0, EXPIRES),
            EndAttempt::Settled(Settlement::Stopped)
        );
        for refused in [PmsError::Unauthorized, PmsError::Forbidden] {
            assert_eq!(
                decide_direct(Err(refused), 0, 0, EXPIRES),
                EndAttempt::Settled(Settlement::TokenRefused)
            );
        }
        assert_eq!(
            decide_direct(
                Err(PmsError::Status(500)),
                2,
                EXPIRES + DIRECT_REAP_MS - 1,
                EXPIRES
            ),
            EndAttempt::Retry(Duration::from_secs(8))
        );
        assert_eq!(
            decide_direct(
                Err(PmsError::Transport("down".into())),
                2,
                EXPIRES + DIRECT_REAP_MS,
                EXPIRES
            ),
            EndAttempt::Settled(Settlement::Expired)
        );
    }

    #[test]
    fn an_orphaned_direct_row_settles_absent_once_plex_reaped_it() {
        assert_eq!(direct_orphan(EXPIRES, EXPIRES), None);
        assert_eq!(direct_orphan(EXPIRES + DIRECT_REAP_MS - 1, EXPIRES), None);
        assert_eq!(
            direct_orphan(EXPIRES + DIRECT_REAP_MS, EXPIRES),
            Some(Settlement::Absent)
        );
        assert_eq!(
            direct_orphan_told(Ok(()), EXPIRES, EXPIRES),
            Some(Settlement::Absent)
        );
        assert_eq!(
            direct_orphan_told(Err(PmsError::Unauthorized), EXPIRES, EXPIRES),
            Some(Settlement::TokenRefused)
        );
        assert_eq!(
            direct_orphan_told(Err(PmsError::Status(500)), EXPIRES, EXPIRES),
            None
        );
        assert_eq!(
            direct_orphan_told(
                Err(PmsError::Status(500)),
                EXPIRES + DIRECT_REAP_MS,
                EXPIRES
            ),
            Some(Settlement::Absent)
        );
    }

    #[test]
    fn backoff_is_capped() {
        assert_eq!(backoff(0), Duration::from_secs(2));
        assert_eq!(backoff(4), Duration::from_secs(32));
        assert_eq!(backoff(5), Duration::from_secs(60));
        assert_eq!(backoff(u32::MAX), Duration::from_secs(60));
    }
}

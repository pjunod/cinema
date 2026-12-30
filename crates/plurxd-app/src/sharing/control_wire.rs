//! Closed shared playback control refusal and retry-hint wire.

/// The peer envelope around the Source’s four-second owned control exchange.
/// It starts once the Source connection is open; the viewer’s client aborts
/// its control six seconds after sending it, so do not raise this.
pub const SOURCE_CONTROL_PEER_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedControlRefusalCode {
    StaleControl,
    OwnerChanged,
    RateLimited,
    SessionEnded,
    OwnerTransition,
    OwnerLost,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedControlRefusal {
    pub code: SharedControlRefusalCode,
    pub retry_after_ms: Option<u32>,
}

impl SharedControlRefusal {
    pub fn from_state(error: plurxd_playback::playback_control::ControlStateError) -> Self {
        use SharedControlRefusalCode as C;
        let (code, retry_after_ms) = match error {
            plurxd_playback::playback_control::ControlStateError::StaleGeneration
            | plurxd_playback::playback_control::ControlStateError::StaleClient
            | plurxd_playback::playback_control::ControlStateError::StaleSequence => {
                (C::StaleControl, None)
            }
            plurxd_playback::playback_control::ControlStateError::OwnerChanged => {
                (C::OwnerChanged, None)
            }
            plurxd_playback::playback_control::ControlStateError::RateLimited(after) => {
                (C::RateLimited, Some(after.clamp(1, 60_000)))
            }
            // Shared controls are VOD current-rendition only; a rolling or
            // paused terminal on the Source is still an ended session to B.
            plurxd_playback::playback_control::ControlStateError::SessionEnded
            | plurxd_playback::playback_control::ControlStateError::RollingEnded(_)
            | plurxd_playback::playback_control::ControlStateError::PauseExpired => {
                (C::SessionEnded, None)
            }
            plurxd_playback::playback_control::ControlStateError::OwnerTransition => {
                (C::OwnerTransition, Some(500))
            }
            plurxd_playback::playback_control::ControlStateError::OwnerLost => (C::OwnerLost, None),
            plurxd_playback::playback_control::ControlStateError::Unavailable => {
                (C::Unavailable, Some(500))
            }
        };
        Self {
            code,
            retry_after_ms,
        }
    }
    /// A well-formed refusal carries a retry hint exactly when its code is
    /// one a client retries on the server's cadence.
    pub fn is_valid(&self) -> bool {
        use SharedControlRefusalCode as C;
        match self.code {
            C::RateLimited => self
                .retry_after_ms
                .is_some_and(|after| (1..=60_000).contains(&after)),
            C::OwnerTransition | C::Unavailable => self.retry_after_ms == Some(500),
            C::StaleControl | C::OwnerChanged | C::SessionEnded | C::OwnerLost => {
                self.retry_after_ms.is_none()
            }
        }
    }
}
